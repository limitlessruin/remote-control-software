use crate::{Command, Events};
use anyhow::{ensure, Result};
use rcs_net::{
    files::{self, PartialFile},
    tools::ToolClient,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, Semaphore},
};

pub async fn list(
    client: &ToolClient,
    remote: bool,
    path: String,
    mkdir: Option<String>,
) -> Result<Value> {
    let listing = if remote {
        client.list(path, mkdir).await?
    } else {
        files::list(&path, mkdir.as_deref()).await?
    };
    Ok(serde_json::to_value(listing)?)
}

#[derive(Deserialize)]
pub struct Transfer {
    name: String,
    local: PathBuf,
    remote: String,
    upload: bool,
    size: u64,
}

impl Transfer {
    pub async fn run(
        self,
        client: &ToolClient,
        events: &Events,
        id: u32,
        slots: Arc<Semaphore>,
        mut commands: mpsc::Receiver<Command>,
    ) -> Result<Value> {
        let mut paused = false;
        let _permit = loop {
            tokio::select! {
                cmd = commands.recv() => match cmd {
                    Some(Command::Pause {paused: flag,..}) => paused=flag,
                    _ => return Ok(json!("cancelled")),
                },
                permit = slots.acquire(), if !paused => break permit?,
            }
        };
        let mut copy = CopyState {
            id,
            commands: &mut commands,
            size: self.size,
            events,
        };
        if self.upload {
            let (mut src, size) = files::open(&self.local, &self.name).await?;
            ensure!(size == self.size, "源文件大小已改变，请刷新后重试");
            let mut upload = client.upload(self.remote, self.name, size).await?;
            match copy.stream(&mut src, &mut upload.content).await {
                Ok(true) => upload.saved().await?,
                Ok(false) => {
                    upload.cancel();
                    return Ok(json!("cancelled"));
                }
                Err(err) => return Err(upload.failed(err).await),
            }
        } else {
            let (part, mut dst) = PartialFile::create(&self.local, &self.name).await?;
            let (size, mut src) = client.download(self.remote, self.name).await?;
            ensure!(size == self.size, "源文件大小已改变，请刷新后重试");
            if !copy.stream(&mut src, &mut dst).await? {
                return Ok(json!("cancelled"));
            }
            drop(dst);
            part.publish().await?;
        }
        Ok(json!("done"))
    }
}

struct CopyState<'a> {
    id: u32,
    size: u64,
    commands: &'a mut mpsc::Receiver<Command>,
    events: &'a Events,
}

impl CopyState<'_> {
    async fn stream(
        &mut self,
        src: &mut (impl AsyncRead + Unpin),
        dst: &mut (impl AsyncWrite + Unpin),
    ) -> Result<bool> {
        let mut bytes = 0;
        let mut buf = vec![0; 128 * 1024];
        let mut last = Instant::now();
        let mut paused = false;
        self.events
            .emit(json!({"type":"progress","id":self.id,"bytes":0}))
            .await;
        loop {
            while paused || !self.commands.is_empty() {
                match self.commands.recv().await {
                    Some(Command::Pause { paused: flag, .. }) => paused = flag,
                    _ => return Ok(false),
                }
            }
            let n = src.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            bytes += n as u64;
            ensure!(bytes <= self.size, "源文件大小已改变");
            dst.write_all(&buf[..n]).await?;
            if last.elapsed() >= Duration::from_millis(120) {
                self.events
                    .emit(json!({"type":"progress","id":self.id,"bytes":bytes}))
                    .await;
                last = Instant::now();
            }
        }
        dst.flush().await?;
        dst.shutdown().await?;
        ensure!(bytes == self.size, "源文件大小已改变");
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pause_resume_cancel_and_size_mismatch() {
        let (tx, mut commands) = mpsc::channel(4);
        let (events, _out) = mpsc::channel(8);
        let mut copy = CopyState {
            id: 1,
            commands: &mut commands,
            size: 3,
            events: &Events(events),
        };
        let mut output = Vec::new();
        tx.send(Command::Pause {
            id: 1,
            paused: true,
        })
        .await
        .unwrap();
        let mut input = b"abc".as_slice();
        {
            let pending = copy.stream(&mut input, &mut output);
            tokio::pin!(pending);
            assert!(
                tokio::time::timeout(Duration::from_millis(20), &mut pending)
                    .await
                    .is_err()
            );
            tx.send(Command::Pause {
                id: 1,
                paused: false,
            })
            .await
            .unwrap();
            assert!(pending.await.unwrap());
        }
        assert_eq!(&output, b"abc");
        tx.send(Command::Pause {
            id: 1,
            paused: true,
        })
        .await
        .unwrap();
        tx.send(Command::Stop { id: 1 }).await.unwrap();
        assert!(!copy
            .stream(&mut b"xyz".as_slice(), &mut output)
            .await
            .unwrap());
        assert_eq!(&output, b"abc");
        assert!(copy
            .stream(&mut b"xx".as_slice(), &mut output)
            .await
            .is_err());
        assert!(copy
            .stream(&mut b"xxxx".as_slice(), &mut output)
            .await
            .is_err());
    }
}
