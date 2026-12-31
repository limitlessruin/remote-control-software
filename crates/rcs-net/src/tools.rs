//! Files, TCP connections and shells of the host over their own QUIC connection, authorised by the RCS
//! connection password.
//!
//! Every request gets its own bidirectional stream, so QUIC provides encryption, ordering,
//! retransmission and flow control, and one transfer never blocks another.
use crate::{
    auth::Password,
    files::{self, Listing, PartialFile},
    session::{open_tool, read_message, write_message, ConnectionRoute, ToolTarget},
    terminal::Terminal,
};
use anyhow::{anyhow, ensure, Context, Result};
use quinn::{Connection, RecvStream, SendStream};
use rcs_protocol::{ControlMessage, PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicU32, Ordering},
        LazyLock,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::watch,
    task::JoinSet,
    time::timeout,
};
use tracing::info;

const MAX_LISTING_BYTES: usize = 32 * 1024 * 1024;
/// Each forwarded TCP connection takes one, and browsers open many.
const MAX_REQUESTS: u32 = 256;

#[derive(Serialize, Deserialize)]
enum Request {
    List { path: String, mkdir: Option<String> },
    Read { dir: String, name: String },
    Write { dir: String, name: String, size: u64 },
    /// Afterwards, the stream carries the TCP connection.
    Connect { host: String, port: u16 },
    /// Afterwards, the client sends `terminal::Input` and the host the output of a shell.
    Terminal { cols: u16, rows: u16 },
}

/// The host's switch. Turning it off also ends the connections that are open.
static ACCESS: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::channel(true).0);
static CONNECTIONS: AtomicU32 = AtomicU32::new(0);

pub fn allow(enabled: bool) {
    ACCESS.send_replace(enabled);
}

pub fn connections() -> u32 {
    CONNECTIONS.load(Ordering::Relaxed)
}

struct Counted;
impl Counted {
    fn new() -> Self {
        CONNECTIONS.fetch_add(1, Ordering::Relaxed);
        Self
    }
}
impl Drop for Counted {
    fn drop(&mut self) {
        CONNECTIONS.fetch_sub(1, Ordering::Relaxed);
    }
}

type Reply<T> = Result<T, String>;

/// Why this host refuses its tools to clients that know its password.
pub(crate) fn refusal(password: &Password) -> Option<&'static str> {
    if !*ACCESS.borrow() {
        return Some("远端已在 RCS 设置中关闭「允许远程工具」");
    }
    (!password.is_private()).then_some(
        "远端还在用公开的默认连接密码，已拒绝使用远程工具。请在两台设备的 RCS 设置中换成相同的新密码",
    )
}

pub(crate) async fn serve(conn: &Connection) {
    conn.set_max_concurrent_bi_streams(MAX_REQUESTS.into());
    let _counted = Counted::new();
    let mut access = ACCESS.subscribe();
    let mut requests = JoinSet::new();
    loop {
        tokio::select! {
            _ = access.wait_for(|allowed| !allowed) => {
                conn.close(2u32.into(), b"tools disabled");
                return;
            }
            Some(_) = requests.join_next() => {}
            stream = conn.accept_bi() => {
                let Ok((send, recv)) = stream else { return };
                requests.spawn(async move {
                    if let Err(err) = respond(send, recv).await {
                        info!("Tool request ended early: {err:#}");
                    }
                });
            }
        }
    }
}

fn reply<T>(result: Result<T>) -> Reply<T> {
    result.map_err(|err| format!("{err:#}"))
}

async fn respond(mut send: SendStream, mut recv: RecvStream) -> Result<()> {
    match read_message(&mut recv).await? {
        Request::List { path, mkdir } => {
            let listing = reply(files::list(&path, mkdir.as_deref()).await);
            send.write_all(&bincode::serialize(&listing)?).await?;
        }
        Request::Read { dir, name } => {
            info!("Client downloads {name:?} from {dir:?}");
            let (file, size) = match files::open(Path::new(&dir), &name).await {
                Ok(opened) => opened,
                Err(err) => return write_message(&mut send, &reply::<u64>(Err(err))).await,
            };
            write_message(&mut send, &Reply::Ok(size)).await?;
            // The client compares the size, so a file that shrinks meanwhile is noticed.
            let mut file = file.take(size);
            let mut buf = vec![0; 128 * 1024];
            loop {
                match file.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => send.write_all(&buf[..n]).await?,
                    Err(err) => {
                        let _ = send.reset(1u32.into());
                        return Err(err.into());
                    }
                }
            }
        }
        Request::Write { dir, name, size } => {
            info!("Client uploads {name:?} to {dir:?}");
            let (part, mut file) = match PartialFile::create(Path::new(&dir), &name).await {
                Ok(created) => created,
                Err(err) => return write_message(&mut send, &reply::<()>(Err(err))).await,
            };
            write_message(&mut send, &Reply::Ok(())).await?;
            let result = async {
                let mut bytes = 0;
                let mut buf = vec![0; 128 * 1024];
                while let Some(n) = recv.read(&mut buf).await? {
                    bytes += n as u64;
                    ensure!(bytes <= size, "源文件大小已改变");
                    file.write_all(&buf[..n]).await.context("写入失败")?;
                }
                ensure!(bytes == size, "源文件大小已改变");
                file.flush().await.context("写入失败")
            }
            .await;
            drop(file);
            let result = match result {
                Ok(()) => part.publish().await,
                Err(err) => Err(err),
            };
            write_message(&mut send, &reply(result)).await?;
        }
        #[cfg(not(target_os = "ios"))]
        Request::Terminal { cols, rows } => {
            info!("Client opens a terminal");
            let shell = match crate::shell::Shell::start(cols, rows) {
                Ok(shell) => shell,
                Err(err) => return write_message(&mut send, &reply::<()>(Err(err))).await,
            };
            write_message(&mut send, &Reply::Ok(())).await?;
            shell.run(&mut send, recv).await?;
        }
        #[cfg(target_os = "ios")]
        Request::Terminal { .. } => {
            let answer = reply::<()>(Err(anyhow!("此设备不支持终端")));
            write_message(&mut send, &answer).await?;
        }
        Request::Connect { host, port } => {
            info!("Client connects to {host}:{port}");
            let connect = timeout(Duration::from_secs(10), TcpStream::connect((&*host, port)));
            let socket = match connect.await {
                Ok(socket) => socket.with_context(|| format!("无法连接 {host}:{port}")),
                Err(_) => Err(anyhow!("连接 {host}:{port} 超时")),
            };
            let mut socket = match socket {
                Ok(socket) => socket,
                Err(err) => return write_message(&mut send, &reply::<()>(Err(err))).await,
            };
            socket.set_nodelay(true)?;
            write_message(&mut send, &Reply::Ok(())).await?;
            let mut stream = tokio::io::join(recv, send);
            tokio::io::copy_bidirectional(&mut stream, &mut socket).await?;
            // Closing the stream before its last bytes are acknowledged could lose them.
            let _ = stream.writer_mut().stopped().await;
            return Ok(());
        }
    }
    send.finish()?;
    // Dropping `recv` first would tell the client to stop sending, not that all is done.
    let _ = send.stopped().await;
    Ok(())
}

#[derive(Clone)]
pub struct ToolClient(Connection);

impl ToolClient {
    pub async fn connect(target: &ToolTarget<'_>) -> Result<(Self, ConnectionRoute)> {
        let request = |token| ControlMessage::OpenTools { protocol_version: PROTOCOL_VERSION, token };
        let (conn, route, answer, mut recv, password) = open_tool(target, request).await?;
        match answer {
            ControlMessage::ToolsReady(Ok(())) => {
                let proof = read_message::<Option<String>>(&mut recv).await.unwrap_or_default();
                password.check_host(&conn, proof.as_deref())?;
                Ok((Self(conn), route))
            }
            ControlMessage::ToolsReady(Err(reason)) => Err(anyhow!(reason)),
            _ => Err(anyhow!("远端不支持此功能")),
        }
    }

    pub fn closed(&self) -> bool {
        self.0.close_reason().is_some()
    }

    async fn request(&self, request: &Request) -> Result<(SendStream, RecvStream)> {
        let (mut send, recv) = self.0.open_bi().await?;
        write_message(&mut send, request).await?;
        Ok((send, recv))
    }

    pub async fn list(&self, path: String, mkdir: Option<String>) -> Result<Listing> {
        let (_send, mut recv) = self.request(&Request::List { path, mkdir }).await?;
        let bytes = recv.read_to_end(MAX_LISTING_BYTES).await.context("无法读取目录")?;
        bincode::deserialize::<Reply<Listing>>(&bytes)?.map_err(|err| anyhow!(err))
    }

    /// Returns the size of the file and the stream of its content.
    pub async fn download(&self, dir: String, name: String) -> Result<(u64, RecvStream)> {
        let (_send, mut recv) = self.request(&Request::Read { dir, name }).await?;
        let size = read_message::<Reply<u64>>(&mut recv).await?.map_err(|err| anyhow!(err))?;
        Ok((size, recv))
    }

    pub async fn upload(&self, dir: String, name: String, size: u64) -> Result<Upload> {
        let (send, mut recv) = self.request(&Request::Write { dir, name, size }).await?;
        read_message::<Reply<()>>(&mut recv).await?.map_err(|err| anyhow!("远端: {err}"))?;
        Ok(Upload { content: send, recv })
    }

    /// Starts the shell of the user who runs RCS on the host.
    pub async fn terminal(&self, cols: u16, rows: u16) -> Result<Terminal> {
        let (send, mut recv) = self.request(&Request::Terminal { cols, rows }).await?;
        read_message::<Reply<()>>(&mut recv).await?.map_err(|err| anyhow!("远端: {err}"))?;
        Ok(Terminal { send, recv })
    }

    /// Opens a TCP connection from the host to `host`, which the host resolves.
    pub async fn connect_tcp(
        &self,
        host: String,
        port: u16,
    ) -> Result<tokio::io::Join<RecvStream, SendStream>> {
        let (send, mut recv) = self.request(&Request::Connect { host, port }).await?;
        read_message::<Reply<()>>(&mut recv).await?.map_err(|err| anyhow!("远端: {err}"))?;
        Ok(tokio::io::join(recv, send))
    }
}

pub struct Upload {
    pub content: SendStream,
    recv: RecvStream,
}

impl Upload {
    /// Waits until the host has saved the file. Call it after shutting `content` down.
    pub async fn saved(mut self) -> Result<()> {
        read_message::<Reply<()>>(&mut self.recv).await?.map_err(|err| anyhow!("远端: {err}"))
    }

    /// Prefers the host's reason, such as a full disk, over the write error that it caused here.
    pub async fn failed(mut self, err: anyhow::Error) -> anyhow::Error {
        let reason = read_message::<Reply<()>>(&mut self.recv);
        let reason = timeout(Duration::from_secs(1), reason).await;
        self.cancel();
        match reason {
            Ok(Ok(Err(reason))) => anyhow!("远端: {reason}"),
            _ => err,
        }
    }

    /// Without this, ending the stream early would look like the end of the file.
    pub fn cancel(mut self) {
        let _ = self.content.reset(0u32.into());
    }
}
