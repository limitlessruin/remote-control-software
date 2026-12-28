//! A shell in a pseudo terminal, running as the user who runs RCS.
use crate::{session::read_message, terminal::Input};
use anyhow::{Context, Result};
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, PtySize};
use quinn::{RecvStream, SendStream};
use std::{
    io::{Read, Write},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

/// Ends the shell however the session ends, also when the connection is lost.
struct Kill(Option<Box<dyn ChildKiller + Send + Sync>>);
impl Drop for Kill {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
        }
    }
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { cols: cols.max(1), rows: rows.max(1), pixel_width: 0, pixel_height: 0 }
}

fn shell() -> CommandBuilder {
    let mut command = if cfg!(windows) {
        let mut command = CommandBuilder::new("powershell.exe");
        command.arg("-NoLogo");
        command
    } else {
        // The user's login shell.
        CommandBuilder::new_default_prog()
    };
    if cfg!(unix) {
        command.env("TERM", "xterm-256color");
        // Apps opened from the Finder have no locale, and shells then break non-ASCII text.
        if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() {
            command.env("LANG", "en_US.UTF-8");
        }
    }
    if let Some(home) = std::env::home_dir() {
        command.cwd(home);
    }
    command
}

pub(crate) struct Shell {
    kill: Kill,
    master: Box<dyn portable_pty::MasterPty + Send>,
    keys: mpsc::Sender<Vec<u8>>,
    output: mpsc::Receiver<Vec<u8>>,
    exited: oneshot::Receiver<()>,
}

impl Shell {
    pub fn start(cols: u16, rows: u16) -> Result<Self> {
        let pty = native_pty_system().openpty(size(cols, rows)).context("无法创建终端")?;
        let mut reader = pty.master.try_clone_reader()?;
        let mut writer = pty.master.take_writer()?;
        let mut child = pty.slave.spawn_command(shell()).context("无法启动终端")?;
        let kill = Kill(Some(child.clone_killer()));
        let (out, output) = mpsc::channel(16);
        let (keys, mut typed) = mpsc::channel::<Vec<u8>>(64);
        let (exit, exited) = oneshot::channel();
        // The pseudo terminal only offers blocking calls.
        std::thread::spawn(move || {
            let mut buf = [0; 16 * 1024];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                if out.blocking_send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            while let Some(data) = typed.blocking_recv() {
                if writer.write_all(&data).and_then(|_| writer.flush()).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            let _ = child.wait();
            let _ = exit.send(());
        });
        Ok(Self { kill, master: pty.master, keys, output, exited })
    }

    /// Returns when the shell exits or the client leaves.
    pub async fn run(self, send: &mut SendStream, mut recv: RecvStream) -> Result<()> {
        let Self { mut kill, master, keys, mut output, mut exited } = self;
        let mut input = Box::pin(async move {
            while let Ok(message) = read_message(&mut recv).await {
                match message {
                    Input::Data(data) => {
                        if keys.send(data).await.is_err() {
                            break;
                        }
                    }
                    Input::Resize { cols, rows } => {
                        let _ = master.resize(size(cols, rows));
                    }
                }
            }
            // Keep the terminal until the caller drops it.
            (master, keys)
        });
        loop {
            tokio::select! {
                data = output.recv() => match data {
                    Some(data) => send.write_all(&data).await?,
                    None => break,
                },
                _ = &mut exited => {
                    // Its process ID may belong to another process by now.
                    kill.0 = None;
                    break;
                }
                _ = &mut input => return Ok(()),
            }
        }
        drop(kill);
        // Windows only ends the output when the terminal closes, which waits for it to be read.
        tokio::task::spawn_blocking(move || drop(input));
        while let Ok(Some(data)) = tokio::time::timeout(Duration::from_secs(1), output.recv()).await {
            send.write_all(&data).await?;
        }
        Ok(())
    }
}
