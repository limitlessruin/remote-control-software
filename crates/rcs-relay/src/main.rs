use anyhow::Result;
use clap::Parser;
use rcs_relay::{Config, Relay};
use std::{net::SocketAddr, time::Duration};
use tracing::{info, warn};

#[derive(Parser, Debug)]
#[command(
    name = "rcs-relay",
    about = "RCS public signaling, STUN reflection, P2P hole-punch coordinator & UDP relay server"
)]
struct Args {
    /// TCP signaling & peer directory bind address
    #[arg(long, default_value = "0.0.0.0:29600")]
    bind: SocketAddr,
    /// UDP STUN probe & encrypted QUIC relay bind address
    #[arg(long, default_value = "0.0.0.0:29601")]
    udp_bind: SocketAddr,
    /// Shared access token for devices belonging to this deployment
    #[arg(long, default_value = "dev-secret")]
    token: String,
    /// Seconds without a message after which a device counts as offline
    #[arg(long, default_value_t = 60)]
    ttl_secs: u64,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();
    if args.token == "dev-secret" {
        warn!("the default token is public, so anybody can use this relay; set another one with --token");
    }
    let relay = Relay::bind(Config {
        bind: args.bind,
        udp_bind: args.udp_bind,
        token: args.token,
        ttl: Duration::from_secs(args.ttl_secs),
    })
    .await?;
    info!("rcs-relay ready | TCP signaling: {} | UDP STUN+Relay: {}", args.bind, args.udp_bind);
    relay.run().await;
    Ok(())
}
