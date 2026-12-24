use anyhow::Result;
use clap::Parser;
use rcs_protocol::{PeerInfo, RelayMessage};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;
use tracing::{info, warn};

#[derive(Parser, Debug)]
#[command(name = "rcs-relay", about = "Lightweight RCS peer directory & signaling server")]
struct Args {
    #[arg(long, default_value = "0.0.0.0:29600")]
    bind: SocketAddr,
    #[arg(long, default_value = "dev-secret")]
    token: String,
    #[arg(long, default_value_t = 30)]
    peer_ttl_secs: u64,
}

struct PeerEntry {
    info: PeerInfo,
    last_seen: Instant,
}

type PeerMap = Arc<RwLock<HashMap<String, PeerEntry>>>;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();
    let listener = TcpListener::bind(args.bind).await?;
    let peers: PeerMap = Arc::new(RwLock::new(HashMap::new()));
    let ttl = Duration::from_secs(args.peer_ttl_secs);

    info!("rcs-relay listening on {}", args.bind);

    let cleanup_peers = peers.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(10));
        loop {
            interval.tick().await;
            let now = Instant::now();
            cleanup_peers
                .write()
                .await
                .retain(|_, entry| now.duration_since(entry.last_seen) <= ttl);
        }
    });

    loop {
        let (socket, addr) = listener.accept().await?;
        let peers_ref = peers.clone();
        let token = args.token.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_client(socket, peers_ref, token).await {
                warn!("relay connection {addr} ended: {err:#}");
            }
        });
    }
}

async fn write_msg(stream: &mut TcpStream, msg: &RelayMessage) -> Result<()> {
    let bytes = bincode::serialize(msg)?;
    let len = bytes.len() as u32;
    stream.write_all(&len.to_be_bytes()).await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

async fn read_msg(stream: &mut TcpStream) -> Result<RelayMessage> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > 1024 * 1024 {
        anyhow::bail!("invalid relay message size: {len}");
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).await?;
    Ok(bincode::deserialize(&buf)?)
}

async fn handle_client(mut stream: TcpStream, peers: PeerMap, expected_token: String) -> Result<()> {
    loop {
        let msg = match read_msg(&mut stream).await {
            Ok(m) => m,
            Err(_) => break,
        };
        match msg {
            RelayMessage::Register { token, peer } => {
                if token != expected_token {
                    write_msg(
                        &mut stream,
                        &RelayMessage::Registered {
                            accepted: false,
                            reason: Some("invalid token".into()),
                        },
                    )
                    .await?;
                    continue;
                }
                info!("Registered peer {} ({})", peer.name, peer.device_id);
                peers.write().await.insert(
                    peer.device_id.clone(),
                    PeerEntry {
                        info: peer,
                        last_seen: Instant::now(),
                    },
                );
                write_msg(
                    &mut stream,
                    &RelayMessage::Registered {
                        accepted: true,
                        reason: None,
                    },
                )
                .await?;
            }
            RelayMessage::Heartbeat { device_id } => {
                if let Some(entry) = peers.write().await.get_mut(&device_id) {
                    entry.last_seen = Instant::now();
                }
            }
            RelayMessage::ListPeers { token } => {
                if token != expected_token {
                    write_msg(&mut stream, &RelayMessage::PeerList { peers: vec![] }).await?;
                    continue;
                }
                let list = peers
                    .read()
                    .await
                    .values()
                    .map(|e| e.info.clone())
                    .collect();
                write_msg(&mut stream, &RelayMessage::PeerList { peers: list }).await?;
            }
            _ => {}
        }
    }
    Ok(())
}
