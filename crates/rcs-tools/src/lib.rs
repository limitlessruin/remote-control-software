//! One SSH connection per device workspace. Only the native layer handles file bytes.
mod files;
mod session;

use anyhow::{bail, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{
    runtime::Runtime,
    sync::{mpsc, oneshot, Semaphore},
    task::{JoinHandle, JoinSet},
};

#[derive(Deserialize)]
struct Target {
    relay: String,
    device: String,
    address: String,
    token: String,
    force: bool,
}

#[derive(Deserialize)]
struct Login {
    fingerprint: String,
    user: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Command {
    Open {
        target: Target,
    },
    Login {
        login: Login,
    },
    Close,
    Poll,
    List {
        id: u32,
        remote: bool,
        path: String,
        mkdir: Option<String>,
    },
    Transfer {
        id: u32,
        file: files::Transfer,
    },
    Pause {
        id: u32,
        paused: bool,
    },
    Terminal {
        id: u32,
    },
    Input {
        id: u32,
        data: String,
    },
    Resize {
        id: u32,
        cols: u32,
        rows: u32,
    },
    Forward {
        id: u32,
        local: u16,
        host: String,
        port: u16,
    },
    Stop {
        id: u32,
    },
}

#[derive(Clone)]
struct Events(mpsc::Sender<Value>);
impl Events {
    async fn emit(&self, event: Value) {
        let _ = self.0.send(event).await;
    }
}

struct Workspace {
    task: JoinHandle<()>,
    commands: mpsc::Sender<Command>,
    login: Option<oneshot::Sender<Login>>,
    events: mpsc::Receiver<Value>,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub struct Tools {
    workspace: Option<Workspace>,
    runtime: Option<Runtime>,
}

impl Tools {
    /// Shared by WebView2 and WKWebView. A bounded queue backpressures terminal output.
    pub fn dispatch(&mut self, raw: &str) -> String {
        match self.handle(raw) {
            Ok(batch) if batch.is_empty() => String::new(),
            Ok(batch) => Value::Array(batch).to_string(),
            Err(err) => json!([{"type":"error","error":format!("{err:#}")}]).to_string(),
        }
    }

    fn handle(&mut self, raw: &str) -> Result<Vec<Value>> {
        let command: Command = serde_json::from_str(raw)?;
        let mut batch = Vec::new();
        match command {
            Command::Open { target } => {
                if self.runtime.is_none() {
                    self.runtime = Some(
                        tokio::runtime::Builder::new_multi_thread()
                            .worker_threads(2)
                            .enable_all()
                            .build()?,
                    );
                }
                let (commands, rx) = mpsc::channel(512);
                let (login, approval) = oneshot::channel();
                let (out, events) = mpsc::channel(128);
                let task = self.runtime.as_ref().unwrap().spawn(async move {
                    let events = Events(out);
                    if let Err(err) = run(target, approval, events.clone(), rx).await {
                        events
                            .emit(json!({"type":"error","error":format!("{err:#}")}))
                            .await;
                    }
                });
                self.workspace = Some(Workspace {
                    task,
                    commands,
                    login: Some(login),
                    events,
                });
            }
            Command::Close => self.workspace = None,
            other => {
                if let Some(workspace) = self.workspace.as_mut() {
                    match other {
                        Command::Poll => {
                            while batch.len() < 32 {
                                let Ok(value) = workspace.events.try_recv() else {
                                    break;
                                };
                                batch.push(value);
                            }
                        }
                        Command::Login { login } => {
                            if !workspace
                                .login
                                .take()
                                .is_some_and(|tx| tx.send(login).is_ok())
                            {
                                bail!("登录已过期，请重新连接");
                            }
                        }
                        command => workspace
                            .commands
                            .try_send(command)
                            .map_err(|_| anyhow::anyhow!("工具连接已断开或队列已满"))?,
                    }
                }
            }
        }
        Ok(batch)
    }
}

async fn run(
    target: Target,
    approval: oneshot::Receiver<Login>,
    events: Events,
    mut rx: mpsc::Receiver<Command>,
) -> Result<()> {
    let session = Arc::new(session::Session::connect(target, approval, events.clone()).await?);
    let mut controls = HashMap::<u32, mpsc::Sender<Command>>::new();
    let mut tasks = JoinSet::new();
    let mut check = tokio::time::interval(Duration::from_millis(500));
    let transfers = Arc::new(Semaphore::new(3));
    loop {
        let command = tokio::select! {
            _ = check.tick() => {
                if session.closed() { bail!("远端 SSH 连接已断开"); }
                continue;
            }
            Some(done) = tasks.join_next() => {
                controls.remove(&done?);
                continue;
            }
            command = rx.recv() => match command { Some(c) => c, None => return Ok(()) }
        };
        let id = match command {
            Command::Input { id, .. }
            | Command::Resize { id, .. }
            | Command::Pause { id, .. }
            | Command::Stop { id } => {
                if let Some(tx) = controls.get(&id) {
                    let _ = tx.send(command).await;
                }
                continue;
            }
            Command::List { id, .. }
            | Command::Transfer { id, .. }
            | Command::Terminal { id }
            | Command::Forward { id, .. } => id,
            _ => continue,
        };
        let (tx, inbox) = mpsc::channel(128);
        controls.insert(id, tx);
        let session = session.clone();
        let events = events.clone();
        let slots = transfers.clone();
        tasks.spawn(async move {
            let result = match command {
                Command::List {
                    remote,
                    path,
                    mkdir,
                    ..
                } => files::list(&session, remote, path, mkdir).await,
                Command::Transfer { file, .. } => file.run(&session, id, slots, inbox).await,
                Command::Terminal { .. } => session.terminal(id, inbox).await.map(|_| Value::Null),
                Command::Forward {
                    local, host, port, ..
                } => session
                    .forward(id, local, host, port, inbox)
                    .await
                    .map(|_| Value::Null),
                _ => unreachable!(),
            };
            let (data, error) = match result {
                Ok(value) => (value, None),
                Err(err) => (Value::Null, Some(format!("{err:#}"))),
            };
            events
                .emit(json!({"type":"end","id":id,"data":data,"error":error}))
                .await;
            id
        });
    }
}
