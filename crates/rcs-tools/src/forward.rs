use crate::{Command, Events};
use anyhow::{ensure, Context, Result};
use rcs_net::tools::ToolClient;
use serde_json::json;
use tokio::{net::TcpListener, sync::mpsc, task::JoinSet};

/// Below the host's limit of requests, so that files stay usable next to it.
const MAX_SOCKETS: usize = 64;

pub async fn run(
    client: &ToolClient,
    events: &Events,
    id: u32,
    local: u16,
    host: String,
    port: u16,
    mut commands: mpsc::Receiver<Command>,
) -> Result<()> {
    ensure!(
        local > 0 && port > 0 && !host.trim().is_empty(),
        "请检查端口及目标地址"
    );
    let listener = TcpListener::bind(("127.0.0.1", local))
        .await
        .context("本地端口绑定失败")?;
    events.emit(json!({"type":"listening","id":id})).await;
    let mut sockets = JoinSet::new();
    loop {
        tokio::select! {
            _ = commands.recv() => return Ok(()),
            Some(result) = sockets.join_next() => {
                if let Ok(Err(err)) = result {
                    let err: anyhow::Error = err;
                    events.emit(json!({"type":"forwardError","id":id,"error":format!("{err:#}")})).await;
                }
            }
            accepted = listener.accept(), if sockets.len() < MAX_SOCKETS => {
                let (mut socket, _) = accepted?;
                let client = client.clone();
                let host = host.clone();
                sockets.spawn(async move {
                    socket.set_nodelay(true)?;
                    let mut stream = client.connect_tcp(host, port).await?;
                    // Either side may reset a connection at any time. That is no failure of the rule.
                    let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                    Ok(())
                });
            }
        }
    }
}
