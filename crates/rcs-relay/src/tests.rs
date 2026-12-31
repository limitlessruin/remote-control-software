//! Everything runs on 127.0.0.1. Clients from elsewhere are connections that the test accepts itself
//! and hands to the relay with another address.
use super::*;
use quinn::{Connection as Quic, Endpoint, EndpointConfig, TokioRuntime};
use rcs_net::{
    relay_client::{read_relay_msg, write_relay_msg},
    relay_socket::make_client_socket,
    tls::make_client_config,
    ClientEvent, ClientSession, ConnectFailure, ConnectionRoute, FailureKind, HostServer, HostServerConfig,
};
use rcs_protocol::{encode_probe, encode_relay_data, encode_relay_reg, MediaCodec, StreamProfile};
use rcs_protocol::{RELAY_ROLE_CLIENT, RELAY_ROLE_HOST};
use tokio::task::JoinHandle;

const TOKEN: &str = "relay-secret";

struct TestRelay {
    addr: SocketAddr,
    state: Arc<State>,
    task: JoinHandle<()>,
}

impl Drop for TestRelay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn relay() -> TestRelay {
    relay_with_ttl(Duration::from_secs(60)).await
}

async fn relay_with_ttl(ttl: Duration) -> TestRelay {
    let local = "127.0.0.1:0".parse().unwrap();
    let relay = Relay::bind(Config { bind: local, udp_bind: local, token: TOKEN.into(), ttl }).await.unwrap();
    TestRelay { addr: relay.local_addr().unwrap(), state: relay.state.clone(), task: tokio::spawn(relay.run()) }
}

impl TestRelay {
    /// An address whose connections seem to come from `from`.
    async fn seen_from(&self, from: &str) -> SocketAddr {
        let from = SocketAddr::new(from.parse().unwrap(), 1234);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = self.state.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(state.clone().serve(stream, from));
            }
        });
        addr
    }

    fn udp(&self) -> SocketAddr {
        self.state.udp.local_addr().unwrap()
    }
}

async fn send(stream: &mut TcpStream, message: RelayMessage) {
    write_relay_msg(stream, &message).await.unwrap();
}

async fn receive(stream: &mut TcpStream) -> RelayMessage {
    timeout(Duration::from_secs(5), read_relay_msg(stream)).await.expect("no answer").unwrap()
}

async fn is_closed(stream: &mut TcpStream) -> bool {
    matches!(timeout(Duration::from_secs(5), stream.read(&mut [0; 1])).await, Ok(Ok(0) | Err(_)))
}

async fn register(relay: SocketAddr, device: &str, public_addr: &str) -> TcpStream {
    let mut stream = TcpStream::connect(relay).await.unwrap();
    let peer = PeerInfo {
        device_id: device.into(),
        name: "h".into(),
        platform: "test".into(),
        lan_addrs: vec!["10.0.0.1:1".into()],
        public_addr: Some(public_addr.into()),
        quic_port: 1,
    };
    send(&mut stream, RelayMessage::RegisterHost { token: TOKEN.into(), peer }).await;
    assert!(matches!(receive(&mut stream).await, RelayMessage::Registered { accepted: true, .. }));
    stream
}

/// Devices with their public address.
async fn online(relay: SocketAddr) -> Vec<(String, Option<String>)> {
    let peers = rcs_net::list_online_peers(&relay.to_string(), TOKEN).await.unwrap();
    peers.into_iter().map(|peer| (peer.device_id, peer.public_addr)).collect()
}

fn request(token: &str, device: &str) -> RelayMessage {
    RelayMessage::RequestConnect {
        token: token.into(),
        target_device_id: device.into(),
        client_public_addr: None,
        client_lan_addrs: vec![],
    }
}

/// The reason why the relay does not offer a connection, and whether it hung up.
async fn refusal(relay: SocketAddr, token: &str) -> (String, bool) {
    let mut stream = TcpStream::connect(relay).await.unwrap();
    send(&mut stream, request(token, "nobody")).await;
    let RelayMessage::ConnectOffer { accepted: false, reason, .. } = receive(&mut stream).await else { panic!() };
    let closed = timeout(Duration::from_millis(300), stream.read(&mut [0; 1])).await.is_ok();
    (reason.unwrap(), closed)
}

async fn session(relay: SocketAddr, device: &str) -> u64 {
    let mut stream = TcpStream::connect(relay).await.unwrap();
    send(&mut stream, request(TOKEN, device)).await;
    match receive(&mut stream).await {
        RelayMessage::ConnectOffer { accepted: true, session_id, .. } => session_id,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn wrong_tokens_end_the_connection_and_lock_the_source() {
    let relay = relay().await;
    let elsewhere = relay.seen_from("203.0.113.7").await;
    // An outdated device that tries again and again is no attack.
    for _ in 0..8 {
        assert_eq!(refusal(relay.addr, "old").await, ("invalid token".into(), true));
    }
    assert!(refusal(relay.addr, TOKEN).await.0.contains("offline"));

    for guess in 0..5 {
        assert_eq!(refusal(relay.addr, &guess.to_string()).await, ("invalid token".into(), true));
    }
    for token in ["other", TOKEN] {
        let (reason, closed) = refusal(relay.addr, token).await;
        assert!(reason.contains("中继密码错误次数过多，请在 ") && closed, "{reason}");
    }
    // The same goes for the other two ways in.
    let mut stream = TcpStream::connect(relay.addr).await.unwrap();
    send(&mut stream, RelayMessage::ListPeers { token: TOKEN.into() }).await;
    assert_eq!(receive(&mut stream).await, RelayMessage::PeerList { peers: vec![] });
    assert!(is_closed(&mut stream).await);
    let mut stream = TcpStream::connect(relay.addr).await.unwrap();
    let peer = PeerInfo {
        device_id: "d".into(),
        name: "h".into(),
        platform: "test".into(),
        lan_addrs: vec![],
        public_addr: None,
        quic_port: 1,
    };
    send(&mut stream, RelayMessage::RegisterHost { token: TOKEN.into(), peer }).await;
    assert!(matches!(receive(&mut stream).await, RelayMessage::Registered { accepted: false, .. }));
    assert!(is_closed(&mut stream).await);

    // Others are not affected.
    let (reason, closed) = refusal(elsewhere, TOKEN).await;
    assert!(reason.contains("offline") && !closed, "{reason}");
    let _host = register(elsewhere, "d", "1.1.1.1:1").await;
    assert_eq!(online(elsewhere).await.len(), 1);
}

#[tokio::test]
async fn only_the_owner_changes_a_device() {
    let relay = relay().await;
    let mut host = register(relay.addr, "victim", "1.1.1.1:1").await;
    let change = |to: &str| RelayMessage::UpdatePeerAddr {
        device_id: "victim".into(),
        public_addr: Some(to.into()),
        lan_addrs: vec!["6.6.6.6:6".into()],
    };
    // Without a token, these messages end the connection.
    for message in [change("6.6.6.6:6"), RelayMessage::Heartbeat { device_id: "victim".into() }] {
        let mut stranger = TcpStream::connect(relay.addr).await.unwrap();
        send(&mut stranger, message).await;
        assert!(is_closed(&mut stranger).await);
    }
    let mut other = register(relay.addr, "other", "2.2.2.2:2").await;
    send(&mut other, change("6.6.6.6:6")).await;
    // The answer shows that the relay has read the message before.
    send(&mut other, RelayMessage::ListPeers { token: TOKEN.into() }).await;
    let RelayMessage::PeerList { peers } = receive(&mut other).await else { panic!() };
    let victim = peers.iter().find(|peer| peer.device_id == "victim").unwrap();
    assert_eq!(victim.public_addr.as_deref(), Some("1.1.1.1:1"));
    assert_eq!(victim.lan_addrs, ["10.0.0.1:1"]);

    send(&mut host, change("3.3.3.3:3")).await;
    send(&mut host, RelayMessage::ListPeers { token: TOKEN.into() }).await;
    let RelayMessage::PeerList { peers } = receive(&mut host).await else { panic!() };
    assert!(peers.iter().any(|peer| peer.public_addr.as_deref() == Some("3.3.3.3:3")));
}

#[tokio::test]
async fn others_do_not_keep_a_silent_device_online() {
    let relay = relay_with_ttl(Duration::from_millis(600)).await;
    let _silent = register(relay.addr, "silent", "1.1.1.1:1").await;
    let mut other = register(relay.addr, "other", "2.2.2.2:2").await;
    for _ in 0..12 {
        send(&mut other, RelayMessage::Heartbeat { device_id: "silent".into() }).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(online(relay.addr).await, [("other".into(), Some("2.2.2.2:2".into()))]);
}

#[tokio::test]
async fn an_old_connection_does_not_take_the_new_one_offline() {
    let relay = relay().await;
    let mut old = register(relay.addr, "pc", "1.1.1.1:1").await;
    let mut new = register(relay.addr, "pc", "2.2.2.2:2").await;
    let stale =
        RelayMessage::UpdatePeerAddr { device_id: "pc".into(), public_addr: Some("1.1.1.1:9".into()), lan_addrs: vec![] };
    send(&mut old, stale).await;
    old.shutdown().await.unwrap();
    assert!(is_closed(&mut old).await);
    assert_eq!(online(relay.addr).await, [("pc".into(), Some("2.2.2.2:2".into()))]);
    // Clients reach the new connection.
    let id = session(relay.addr, "pc").await;
    assert!(matches!(receive(&mut new).await, RelayMessage::IncomingConnect { session_id, .. } if session_id == id));
    drop(new);
    let gone = async {
        while !online(relay.addr).await.is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(5), gone).await.expect("still online");
}

#[tokio::test]
async fn strangers_get_nothing_through_the_relay() {
    let relay = relay().await;
    let _host = register(relay.addr, "pc", "1.1.1.1:1").await;
    let id = session(relay.addr, "pc").await;
    let next = session(relay.addr, "pc").await;
    assert!(id.abs_diff(next) > 1000);
    let socket = || async {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        socket.connect(relay.udp()).await.unwrap();
        socket
    };
    let (host, client, stranger) = (socket().await, socket().await, socket().await);
    // The relay handles packets in order, so an answer to a probe means that it has seen the rest.
    let settle = |socket: UdpSocket| async move {
        socket.send(&encode_probe(1)).await.unwrap();
        let mut buf = [0; 2000];
        let len = timeout(Duration::from_secs(5), socket.recv(&mut buf)).await.expect("no answer").unwrap();
        (socket, buf[..len].to_vec())
    };
    let is_probe = |packet: &[u8]| rcs_protocol::decode_probe_ack(packet).is_some();

    // A session the relay did not hand out does not exist, whoever claims it.
    for role in [RELAY_ROLE_HOST, RELAY_ROLE_CLIENT] {
        stranger.send(&encode_relay_reg(12345, role)).await.unwrap();
        stranger.send(&encode_relay_data(12345, role, b"x")).await.unwrap();
    }
    let (stranger, answer) = settle(stranger).await;
    assert!(is_probe(&answer));

    host.send(&encode_relay_reg(id, RELAY_ROLE_HOST)).await.unwrap();
    let (host, _) = settle(host).await;
    client.send(&encode_relay_data(id, RELAY_ROLE_CLIENT, b"hello")).await.unwrap();
    let mut buf = [0; 2000];
    let len = timeout(Duration::from_secs(5), host.recv(&mut buf)).await.unwrap().unwrap();
    assert_eq!(decode_relay_data(&buf[..len]), Some((id, RELAY_ROLE_CLIENT, &b"hello"[..])));

    // Even with the number of a session, its ends cannot be taken over.
    for role in [RELAY_ROLE_HOST, RELAY_ROLE_CLIENT] {
        stranger.send(&encode_relay_reg(id, role)).await.unwrap();
        stranger.send(&encode_relay_data(id, role, b"evil")).await.unwrap();
    }
    let (stranger, answer) = settle(stranger).await;
    assert!(is_probe(&answer));
    host.send(&encode_relay_data(id, RELAY_ROLE_HOST, b"answer")).await.unwrap();
    let len = timeout(Duration::from_secs(5), client.recv(&mut buf)).await.unwrap().unwrap();
    assert_eq!(decode_relay_data(&buf[..len]), Some((id, RELAY_ROLE_HOST, &b"answer"[..])));
    assert!(is_probe(&settle(host).await.1) && is_probe(&settle(stranger).await.1));
}

fn host(relay: SocketAddr) -> HostServer {
    HostServer::bind(HostServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        token: "private".into(),
        relay_token: TOKEN.into(),
        host_name: "h".into(),
        width: 1,
        height: 1,
        fps: 1,
        video_codec: MediaCodec::H264AnnexB,
        audio_codec: None,
        relay_addr: Some(relay.to_string()),
        device_id: Some("pc".into()),
        platform: None,
    })
    .unwrap()
}

async fn wait_online(relay: SocketAddr) {
    let wait = async {
        while online(relay).await.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(5), wait).await.expect("the host did not register");
}

async fn connect(relay: SocketAddr, password: &str) -> Result<ClientSession> {
    let relay = relay.to_string();
    let connect = ClientSession::connect_via_relay(
        &relay, TOKEN.into(), "pc".into(), password.into(), "c".into(), StreamProfile::Office, true,
    );
    timeout(Duration::from_secs(10), connect).await.expect("no answer")
}

/// A relayed connection that does not log in.
async fn silent(relay: &TestRelay, signaling: SocketAddr) -> Result<(Endpoint, Quic)> {
    let socket = make_client_socket("")?;
    let mut endpoint =
        Endpoint::new_with_abstract_socket(EndpointConfig::default(), None, socket.clone(), Arc::new(TokioRuntime))?;
    endpoint.set_default_client_config(make_client_config()?);
    let id = session(signaling, "pc").await;
    let addr = socket.register_relay_route(id, relay.udp());
    // As real clients do. It also gives the host time to register.
    socket.send_relay_reg(id, relay.udp()).await;
    let conn = timeout(Duration::from_secs(5), endpoint.connect(addr, "rcs.local")?).await??;
    Ok((endpoint, conn))
}

#[tokio::test]
async fn hosts_tell_relayed_clients_apart() {
    let relay = relay().await;
    let host = host(relay.addr);
    wait_online(relay.addr).await;
    let (a, b) = (relay.seen_from("203.0.113.7").await, relay.seen_from("2408:1:2:3::4").await);

    let relay_name = relay.addr.to_string();
    for (token, device, kind) in
        [("wrong", "pc", FailureKind::WrongRelayPassword), (TOKEN, "nobody", FailureKind::Offline)]
    {
        let attempt = ClientSession::connect_via_relay(
            &relay_name, token.into(), device.into(), "private".into(), "c".into(), StreamProfile::Office, true,
        );
        assert_eq!(ConnectFailure::of(&attempt.await.err().unwrap()).kind, kind);
    }

    let mut session = connect(b, "private").await.unwrap();
    assert_eq!(session.route, ConnectionRoute::PublicRelay);
    let picture = vec![7; 5000];
    host.media_sender().send_video_frame(MediaCodec::H264AnnexB, true, 1, &picture).await;
    let event = timeout(Duration::from_secs(5), session.next_event()).await.unwrap();
    assert!(matches!(event, Some(ClientEvent::VideoFrame(frame)) if frame.data[..] == picture[..]));

    for _ in 0..5 {
        let err = connect(a, "wrong").await.err().unwrap();
        assert!(!format!("{err:#}").contains("次数过多"), "{err:#}");
    }
    let err = connect(a, "private").await.err().unwrap();
    assert!(format!("{err:#}").contains("连接密码错误次数过多"), "{err:#}");
    // Neither other clients of this relay nor direct ones from its address are locked out.
    connect(b, "private").await.unwrap().close();
    connect(relay.addr, "private").await.unwrap().close();
    host.close();
}

#[tokio::test]
async fn relayed_clients_do_not_take_each_others_places() {
    let relay = relay().await;
    let host = host(relay.addr);
    wait_online(relay.addr).await;
    let (a, b) = (relay.seen_from("203.0.113.7").await, relay.seen_from("203.0.113.8").await);
    let mut waiting = Vec::new();
    for _ in 0..16 {
        waiting.push(silent(&relay, a).await.unwrap());
    }
    let err = connect(a, "private").await.err().expect("got in");
    assert!(format!("{err:#}").contains("refused"), "{err:#}");
    connect(b, "private").await.unwrap().close();
    drop(waiting);
    host.close();
}
