mod auth;
mod direct_path;
mod failure;
mod reconnect;
pub mod bandwidth;
pub mod feedback;
pub mod files;
pub mod fragment;
mod input;
mod link_monitor;
mod media_link;
mod opus;
mod quic_rate;
pub mod relay_client;
pub mod relay_socket;
pub mod session;
#[cfg(not(target_os = "ios"))]
mod shell;
mod terminal;
pub mod tls;
pub mod tools;

pub use failure::{ConnectFailure, FailureKind};
pub use link_monitor::LinkMonitor;
pub use reconnect::ReconnectPolicy;
pub use fragment::{
    fragment_media_frame, fragment_media_frame_default, FrameReassembler, ReassembleOutput,
    ReassembledFrame,
};
pub use relay_client::{detect_lan_addrs, list_online_peers, HostRelayRegistration};
pub use session::{
    now_micros, ClientEvent, ClientSession, ClientStats, ConnectStage, ConnectionRoute, HostEvent,
    HostMediaSender, HostServer, HostServerConfig, ToolTarget,
};
