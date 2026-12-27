use crate::{session::Session, Command, Events};
use anyhow::{ensure, Context, Result};
use russh_sftp::protocol::OpenFlags;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};
use tokio::{
    fs,
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, Semaphore},
};

#[derive(Serialize)]
struct Entry {
    name: String,
    dir: bool,
    size: u64,
    modified: Option<u64>,
}

fn check_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty()
            && !matches!(name, "." | "..")
            && !name.contains(['/', '\\', ':', '\0'])
            && !name.ends_with([' ', '.']),
        "文件名无效"
    );
    Ok(())
}

fn remote_child(path: &str, name: &str) -> String {
    format!("{}/{name}", path.trim_end_matches('/'))
}

fn home() -> Result<PathBuf> {
    let home = std::env::home_dir().context("无法定位用户目录")?;
    let downloads = home.join(if cfg!(target_os = "ios") {
        "Documents"
    } else {
        "Downloads"
    });
    Ok(if downloads.is_dir() { downloads } else { home })
}

pub async fn list(
    session: &Session,
    remote: bool,
    path: String,
    mkdir: Option<String>,
) -> Result<Value> {
    if let Some(name) = &mkdir {
        check_name(name)?;
    }
    let mut entries = Vec::new();
    let (path, parent) = if remote {
        let sftp = session.sftp().await?;
        let path = sftp
            .canonicalize(if path.is_empty() { "." } else { &path })
            .await?;
        if let Some(name) = mkdir {
            sftp.create_dir(remote_child(&path, &name)).await?;
        }
        for item in sftp.read_dir(path.clone()).await? {
            let meta = item.metadata();
            if !item.file_type().is_dir() && !item.file_type().is_file() {
                continue;
            }
            entries.push(Entry {
                name: item.file_name(),
                dir: item.file_type().is_dir(),
                size: meta.size.unwrap_or(0),
                modified: meta.mtime.map(u64::from),
            });
        }
        let parent = path
            .trim_end_matches('/')
            .rsplit_once('/')
            .map(|(p, _)| if p.is_empty() { "/" } else { p })
            .map(str::to_owned);
        (path, parent)
    } else {
        let path = if path.is_empty() {
            home()?
        } else {
            PathBuf::from(path)
        };
        ensure!(path.is_absolute(), "请输入绝对路径");
        if let Some(name) = mkdir {
            fs::create_dir(path.join(name)).await?;
        }
        let mut items = fs::read_dir(&path).await?;
        while let Some(item) = items.next_entry().await? {
            let Ok(meta) = item.metadata().await else {
                continue;
            };
            if !meta.is_dir() && !meta.is_file() {
                continue;
            }
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            entries.push(Entry {
                name,
                dir: meta.is_dir(),
                size: meta.len(),
                modified: meta
                    .modified()
                    .ok()
                    .and_then(|v| v.duration_since(UNIX_EPOCH).ok())
                    .map(|v| v.as_secs()),
            });
        }
        let parent = path.parent().and_then(Path::to_str).map(str::to_owned);
        (path.to_string_lossy().into_owned(), parent)
    };
    entries.sort_by_cached_key(|e| (!e.dir, e.name.to_lowercase()));
    Ok(json!({"path":path,"parent":parent,"entries":entries}))
}

#[derive(Deserialize)]
pub struct Transfer {
    name: String,
    local: PathBuf,
    remote: String,
    upload: bool,
    size: u64,
}

struct PartialFile(PathBuf);
impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Transfer {
    pub async fn run(
        self,
        session: &Session,
        id: u32,
        slots: Arc<Semaphore>,
        mut commands: mpsc::Receiver<Command>,
    ) -> Result<Value> {
        check_name(&self.name)?;
        ensure!(self.local.is_absolute(), "本地路径无效");
        let local = self.local.join(&self.name);
        let remote = remote_child(&self.remote, &self.name);
        let temp = format!(".rcs-{:016x}.part", rand::random::<u64>());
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
        let sftp = session.sftp().await?;
        let mut copy = CopyState {
            id,
            commands: &mut commands,
            size: self.size,
            events: &session.events,
        };
        if self.upload {
            ensure!(
                !sftp.try_exists(remote.clone()).await?,
                "远端已存在同名文件"
            );
            let mut src = fs::File::open(local).await?;
            ensure!(src.metadata().await?.is_file(), "仅支持普通文件");
            let part = remote_child(&self.remote, &temp);
            let mut dst = sftp
                .open_with_flags(
                    part.clone(),
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                )
                .await?;
            let result = copy.stream(&mut src, &mut dst).await;
            drop(dst);
            let publish = match result {
                Ok(true) => sftp.rename(part.clone(), remote).await.map_err(Into::into),
                Ok(false) => {
                    sftp.remove_file(part).await?;
                    return Ok(json!("cancelled"));
                }
                Err(err) => Err(err),
            };
            if let Err(err) = publish {
                let _ = sftp.remove_file(part).await;
                return Err(err);
            }
        } else {
            ensure!(!local.try_exists()?, "本机已存在同名文件");
            let mut src = sftp.open(remote).await?;
            let part = self.local.join(temp);
            let output = fs::File::create_new(&part).await?;
            let part = PartialFile(part);
            let mut dst = output;
            if !copy.stream(&mut src, &mut dst).await? {
                return Ok(json!("cancelled"));
            }
            drop(dst);
            // Publish atomically, never replacing an existing file, even in a race.
            fs::hard_link(&part.0, local)
                .await
                .context("保存失败，请检查同名文件和磁盘硬链接支持")?;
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
                    _ => {
                        dst.shutdown().await?;
                        return Ok(false);
                    }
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

    #[test]
    fn reject_paths_from_remote_filenames() {
        for invalid in ["", "..", ".", "a/b", r"..\a", "C:other", "stream:alt", "a."] {
            assert!(check_name(invalid).is_err());
        }
        check_name("图片 01.jpg").unwrap();
        assert_eq!(remote_child("/", "a"), "/a");
        assert_eq!(remote_child("/C:/", "b"), "/C:/b");
    }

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
