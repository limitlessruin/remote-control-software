use crate::{Command, Events};
use anyhow::Result;
use base64::{engine::general_purpose::STANDARD, Engine};
use rcs_net::tools::ToolClient;
use serde_json::json;
use tokio::sync::mpsc;

pub async fn run(
    client: &ToolClient,
    events: &Events,
    id: u32,
    mut commands: mpsc::Receiver<Command>,
) -> Result<()> {
    let mut terminal = client.terminal(80, 24).await?;
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Input { data, .. }) => terminal.input(data.into_bytes()).await?,
                Some(Command::Resize { cols, rows, .. }) => terminal.resize(cols, rows).await?,
                _ => return Ok(()),
            },
            data = terminal.output() => match data? {
                Some(data) => {
                    events.emit(json!({"type":"output","id":id,"data":STANDARD.encode(data)})).await;
                }
                None => return Ok(()),
            }
        }
    }
}
