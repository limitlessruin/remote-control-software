use crate::{Command, Events, Login, Target};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use russh::{
    client,
    keys::{HashAlg, PublicKeyOrCertificate},
    ChannelMsg,
};
use russh_sftp::client::SftpSession;
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot, OnceCell},
    task::JoinSet,
    time::timeout,
};

struct Verify {
    approval: Option<oneshot::Receiver<Login>>,
    credentials: Option<oneshot::Sender<Login>>,
    verified: Option<String>,
    events: Events,
}

impl client::Handler for Verify {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = server else {
            return Ok(false);
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        if let Some(expected) = &self.verified {
            return Ok(expected == &fingerprint);
        }
        self.events
            .emit(json!({"type":"verify","fingerprint":fingerprint}))
            .await;
        let Some(approval) = self.approval.take() else {
            return Ok(false);
        };
        let Ok(login) = approval.await else {
            return Ok(false);
        };
        if login.fingerprint != fingerprint {
            return Ok(false);
        }
        self.verified = Some(fingerprint);
        Ok(self
            .credentials
            .take()
            .is_some_and(|tx| tx.send(login).is_ok()))
    }
}

pub struct Session {
    ssh: client::Handle<Verify>,
    files: OnceCell<SftpSession>,
    pub events: Events,
}

impl Session {
    pub async fn connect(
        target: Target,
        approval: oneshot::Receiver<Login>,
        events: Events,
    ) -> Result<Self> {
        let (stream, route) = timeout(
            Duration::from_secs(30),
            rcs_net::ClientSession::ssh_stream(
                &target.relay,
                &target.device,
                &target.address,
                target.token,
                target.force,
            ),
        )
        .await
        .context("连接远端超时")??;
        let (credentials, login) = oneshot::channel();
        let verify = Verify {
            events: events.clone(),
            credentials: Some(credentials),
            approval: Some(approval),
            verified: None,
        };
        let mut config = client::Config::default();
        config.keepalive_interval = Some(Duration::from_secs(15));
        let mut ssh = timeout(
            Duration::from_secs(100),
            client::connect_stream(Arc::new(config), stream, verify),
        )
        .await
        .context("SSH 确认超时")??;
        let login = login.await?;
        let result = timeout(
            Duration::from_secs(15),
            ssh.authenticate_password(login.user, login.password),
        )
        .await
        .context("SSH 登录超时")??;
        ensure!(
            result.success(),
            "SSH 登录失败，请检查系统账号、密码和远端密码登录设置"
        );
        events
            .emit(json!({"type":"ready","route":route.label()}))
            .await;
        Ok(Self {
            ssh,
            files: OnceCell::new(),
            events,
        })
    }

    pub fn closed(&self) -> bool {
        self.ssh.is_closed()
    }

    pub async fn sftp(&self) -> Result<&SftpSession> {
        self.files
            .get_or_try_init(|| async {
                let channel = self.ssh.channel_open_session().await?;
                channel.request_subsystem(true, "sftp").await?;
                Ok(SftpSession::new(channel.into_stream()).await?)
            })
            .await
    }

    pub async fn terminal(&self, id: u32, mut commands: mpsc::Receiver<Command>) -> Result<()> {
        let mut channel = self.ssh.channel_open_session().await?;
        channel
            .request_pty(true, "xterm-256color", 80, 24, 0, 0, &[])
            .await?;
        channel.request_shell(true).await?;
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Input { data, .. }) => channel.data_bytes(data.into_bytes()).await?,
                    Some(Command::Resize { cols, rows, .. }) => channel.window_change(cols, rows, 0, 0).await?,
                    _ => { let _ = channel.close().await; break; }
                },
                message = channel.wait() => match message {
                    Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                        self.events.emit(json!({"type":"output","id":id,"data":STANDARD.encode(data)})).await;
                    }
                    Some(ChannelMsg::Failure) => bail!("远端拒绝打开终端"),
                    Some(ChannelMsg::Close | ChannelMsg::Eof) | None => break,
                    _ => {}
                }
            }
        }
        Ok(())
    }

    pub async fn forward(
        self: Arc<Self>,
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
        self.events.emit(json!({"type":"listening","id":id})).await;
        let mut sockets = JoinSet::new();
        loop {
            tokio::select! {
                _ = commands.recv() => return Ok(()),
                Some(result) = sockets.join_next() => {
                    if let Ok(Err(err)) = result {
                        self.events.emit(json!({"type":"forwardError","id":id,"error":format!("{err:#}")})).await;
                    }
                }
                accepted = listener.accept(), if sockets.len() < 64 => {
                    let (mut socket, addr) = accepted?;
                    let session = self.clone();
                    let host = host.clone();
                    sockets.spawn(async move {
                        let channel = timeout(Duration::from_secs(15), session.ssh.channel_open_direct_tcpip(
                            host, port.into(), addr.ip().to_string(), addr.port().into()
                        )).await.context("连接目标超时")??;
                        tokio::io::copy_bidirectional(&mut socket, &mut channel.into_stream()).await?;
                        Ok::<_,anyhow::Error>(())
                    });
                }
            }
        }
    }
}
