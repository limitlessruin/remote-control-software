//! Lets devices find each other, and passes on their encrypted packets if they cannot connect
//! directly.
mod sessions;
#[cfg(test)]
mod tests;

use anyhow::{bail, Result};
use rcs_guard::{wait_text, Entry, Limiter, Place, Refusal, WaitingRoom};
use rcs_protocol::{decode_probe, decode_relay_data, decode_relay_reg, encode_probe_ack, PeerInfo, RelayMessage, RelayRefusal};
use sessions::Sessions;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::mpsc,
    task::JoinSet,
    time::timeout,
};
use tracing::{debug, info, warn};

/// Far more than names and addresses need.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// How long a connection may take to send the token, and to accept an answer.
const PATIENCE: Duration = Duration::from_secs(10);

pub struct Config {
    pub bind: SocketAddr,
    pub udp_bind: SocketAddr,
    pub token: String,
    /// A device that sends nothing for this long is offline. Devices report every 20 seconds.
    pub ttl: Duration,
}

pub struct Relay {
    tcp: TcpListener,
    state: Arc<State>,
}

struct Peer {
    info: PeerInfo,
    /// The connection that registered it. Only that one may change or remove it.
    owner: u64,
    push: mpsc::Sender<Vec<u8>>,
}

struct State {
    token: String,
    ttl: Duration,
    udp: UdpSocket,
    udp_port: u16,
    peers: Mutex<HashMap<String, Peer>>,
    sessions: Mutex<Sessions>,
    limiter: Limiter,
    waiting: WaitingRoom,
    connections: AtomicU64,
}

impl Relay {
    pub async fn bind(config: Config) -> Result<Self> {
        let tcp = TcpListener::bind(config.bind).await?;
        let udp = UdpSocket::bind(config.udp_bind).await?;
        let state = State {
            token: config.token,
            ttl: config.ttl,
            udp_port: udp.local_addr()?.port(),
            udp,
            peers: Mutex::default(),
            sessions: Mutex::default(),
            limiter: Limiter::default(),
            waiting: WaitingRoom::new(256, 32),
            connections: AtomicU64::new(0),
        };
        Ok(Self { tcp, state: Arc::new(state) })
    }

    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.tcp.local_addr()?)
    }

    /// Runs until it is dropped, which also ends all connections.
    pub async fn run(self) {
        let mut connections = JoinSet::new();
        let mut cleanup = tokio::time::interval(Duration::from_secs(15));
        let state = self.state;
        let udp = state.clone().run_udp();
        tokio::pin!(udp);
        loop {
            tokio::select! {
                _ = &mut udp => return,
                _ = cleanup.tick() => state.sessions().remove_idle(Instant::now()),
                Some(_) = connections.join_next() => {}
                accepted = self.tcp.accept() => match accepted {
                    Ok((stream, from)) => {
                        connections.spawn(state.clone().serve(stream, from));
                    }
                    Err(err) => {
                        // Such as too many open files, which passes.
                        warn!("cannot accept connections: {err}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                },
            }
        }
    }
}

impl State {
    fn peers(&self) -> MutexGuard<'_, HashMap<String, Peer>> {
        self.peers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn run_udp(self: Arc<Self>) {
        let mut buf = vec![0u8; 65535];
        loop {
            let (len, from) = match self.udp.recv_from(&mut buf).await {
                Ok(received) => received,
                Err(err) => {
                    warn!("UDP relay recv error: {err}");
                    continue;
                }
            };
            let packet = &buf[..len];
            if let Some(nonce) = decode_probe(packet) {
                let _ = self.udp.send_to(&encode_probe_ack(nonce, from), from).await;
            } else if let Some((id, role)) = decode_relay_reg(packet) {
                self.sessions().heard(id, role, from, Instant::now());
            } else if let Some((id, role, _)) = decode_relay_data(packet) {
                let to = self.sessions().forward(id, role, from, Instant::now());
                if let Some(to) = to {
                    let _ = self.udp.send_to(packet, to).await;
                }
            }
        }
    }

    /// Returns the reason if the token is refused.
    fn check(&self, from: IpAddr, token: &str) -> Result<(), RelayRefusal> {
        // A device with an outdated token tries it again and again. That is one guess, and must not
        // lock out the other devices behind the same address.
        self.limiter.attempt_guess(from, token, || token == self.token).map_err(|refusal| match refusal {
            Refusal::WrongPassword => RelayRefusal::WrongToken,
            Refusal::Locked(wait) => RelayRefusal::LockedOut(wait_text(wait)),
        })
    }

    async fn serve(self: Arc<Self>, stream: TcpStream, from: SocketAddr) {
        let from = SocketAddr::new(from.ip().to_canonical(), from.port());
        let Entry::Enter(place) = self.waiting.enter(from.ip(), true) else {
            debug!("too many connections without a token, refused {from}");
            return;
        };
        let _ = stream.set_nodelay(true);
        let (mut reader, mut writer) = stream.into_split();
        let (answers, mut outgoing) = mpsc::channel::<Vec<u8>>(64);
        let mut writing = tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                if !matches!(timeout(PATIENCE, write_frame(&mut writer, &message)).await, Ok(Ok(()))) {
                    return;
                }
            }
            let _ = writer.shutdown().await;
        });

        let mut connection = Connection {
            state: self.clone(),
            id: self.connections.fetch_add(1, Ordering::Relaxed),
            from,
            answers,
            place: Some(place),
            device: None,
        };
        loop {
            let patience = if connection.place.is_some() { PATIENCE } else { self.ttl };
            let Ok(Ok(message)) = timeout(patience, read_message(&mut reader)).await else { break };
            if let Err(err) = connection.handle(message).await {
                debug!("closing signaling connection {from}: {err:#}");
                break;
            }
        }
        drop(connection);
        // Delivers what is still queued, such as why the token was refused.
        if timeout(PATIENCE, &mut writing).await.is_err() {
            writing.abort();
        }
    }
}

struct Connection {
    state: Arc<State>,
    id: u64,
    from: SocketAddr,
    answers: mpsc::Sender<Vec<u8>>,
    /// Given back once the token was right.
    place: Option<Place>,
    device: Option<String>,
}

impl Connection {
    /// An error ends the connection.
    async fn handle(&mut self, message: RelayMessage) -> Result<()> {
        let state = self.state.clone();
        let relay_udp_port = state.udp_port;
        match message {
            RelayMessage::RegisterHost { token, mut peer } => {
                let refused = self.check(&token);
                let reason = refused.as_ref().err().map(RelayRefusal::to_string);
                if refused.is_ok() {
                    // A first guess until the device has found out its address by UDP.
                    let guess = SocketAddr::new(self.from.ip(), peer.quic_port);
                    peer.public_addr.get_or_insert_with(|| guess.to_string());
                    self.register(peer);
                }
                self.answer(&RelayMessage::Registered { accepted: refused.is_ok(), reason, relay_udp_port }).await?;
                refused.map_err(anyhow::Error::msg)
            }
            RelayMessage::ListPeers { token } => {
                let refused = self.check(&token);
                let peers = match refused {
                    Ok(()) => state.peers().values().map(|peer| peer.info.clone()).collect(),
                    // This message has no field for a reason.
                    Err(_) => Vec::new(),
                };
                self.answer(&RelayMessage::PeerList { peers }).await?;
                refused.map_err(anyhow::Error::msg)
            }
            RelayMessage::RequestConnect { token, target_device_id, client_public_addr, client_lan_addrs } => {
                let refused = self.check(&token);
                let offer = refused
                    .clone()
                    .and_then(|()| self.introduce(&target_device_id, client_public_addr, client_lan_addrs));
                let answer = match offer {
                    Ok((session_id, host)) => RelayMessage::ConnectOffer {
                        accepted: true,
                        reason: None,
                        session_id,
                        host_public_addr: host.public_addr,
                        host_lan_addrs: host.lan_addrs,
                        relay_udp_port,
                    },
                    Err(reason) => RelayMessage::ConnectOffer {
                        accepted: false,
                        reason: Some(reason.to_string()),
                        session_id: 0,
                        host_public_addr: None,
                        host_lan_addrs: vec![],
                        relay_udp_port,
                    },
                };
                self.answer(&answer).await?;
                refused.map_err(anyhow::Error::msg)
            }
            _ if self.place.is_some() => bail!("no token"),
            RelayMessage::UpdatePeerAddr { device_id, public_addr, lan_addrs } => {
                if let Some(peer) = state.peers().get_mut(&device_id).filter(|peer| peer.owner == self.id) {
                    if public_addr.is_some() {
                        peer.info.public_addr = public_addr;
                    }
                    if !lan_addrs.is_empty() {
                        peer.info.lan_addrs = lan_addrs;
                    }
                }
                Ok(())
            }
            // That a message came is enough: the device stays online as long as its connection.
            _ => Ok(()),
        }
    }

    fn check(&mut self, token: &str) -> Result<(), RelayRefusal> {
        let result = self.state.check(self.from.ip(), token);
        match &result {
            Ok(()) => self.place = None,
            Err(reason) => warn!("refused {}: {reason}", self.from),
        }
        result
    }

    async fn answer(&self, message: &RelayMessage) -> Result<()> {
        Ok(self.answers.send(bincode::serialize(message)?).await?)
    }

    fn register(&mut self, info: PeerInfo) {
        info!("Host online: {} [{}] ({}) pub={:?}", info.name, info.device_id, info.platform, info.public_addr);
        self.unregister();
        self.device = Some(info.device_id.clone());
        // Replaces an older connection of the same device, which may not have noticed its end yet.
        let peer = Peer { owner: self.id, push: self.answers.clone(), info };
        self.state.peers().insert(peer.info.device_id.clone(), peer);
    }

    fn unregister(&mut self) {
        let Some(device) = self.device.take() else { return };
        let mut peers = self.state.peers();
        if peers.get(&device).is_some_and(|peer| peer.owner == self.id) {
            peers.remove(&device);
            info!("Host offline: {device}");
        }
    }

    /// Creates a session and tells the host about it.
    fn introduce(
        &self,
        device: &str,
        client_public_addr: Option<String>,
        client_lan_addrs: Vec<String>,
    ) -> Result<(u64, PeerInfo), RelayRefusal> {
        let offline = || RelayRefusal::Offline { device: device.into() };
        let (host, push) = {
            let peers = self.state.peers();
            let peer = peers.get(device).ok_or_else(offline)?;
            (peer.info.clone(), peer.push.clone())
        };
        let session_id = self.state.sessions().create(Instant::now()).ok_or(RelayRefusal::Busy)?;
        let message = RelayMessage::IncomingConnect {
            session_id,
            client_public_addr,
            client_lan_addrs,
            relay_udp_port: self.state.udp_port,
        };
        let message = message.to_bytes_with_client_ip(self.from.ip()).map_err(|err| RelayRefusal::Other(err.to_string()))?;
        // Not waiting: a host that reads nothing must not hold up its clients.
        push.try_send(message).map_err(|_| offline())?;
        info!("Coordinating session: {} -> {} [{device}]", self.from, host.name);
        Ok((session_id, host))
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.unregister();
    }
}

async fn write_frame(writer: &mut (impl AsyncWriteExt + Unpin), message: &[u8]) -> Result<()> {
    writer.write_all(&(message.len() as u32).to_be_bytes()).await?;
    writer.write_all(message).await?;
    Ok(())
}

async fn read_message(reader: &mut (impl AsyncReadExt + Unpin)) -> Result<RelayMessage> {
    let len = reader.read_u32().await? as usize;
    if len == 0 || len > MAX_MESSAGE_BYTES {
        bail!("invalid message size: {len}");
    }
    let mut message = vec![0; len];
    reader.read_exact(&mut message).await?;
    Ok(bincode::deserialize(&message)?)
}
