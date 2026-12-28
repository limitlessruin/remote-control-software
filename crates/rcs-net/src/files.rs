//! Listing, reading and safely creating files, for both ends of a transfer.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use tokio::fs;

/// Lists the drives. Windows has no directory above them.
const DRIVES: &str = "此电脑";

#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub modified: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Listing {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<Entry>,
}

pub fn check_name(name: &str) -> Result<()> {
    ensure!(
        !name.trim().is_empty()
            && !matches!(name, "." | "..")
            && !name.contains(['/', '\\', ':', '\0'])
            && !name.ends_with([' ', '.']),
        "文件名无效"
    );
    Ok(())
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

fn drives() -> Listing {
    let entries = (b'A'..=b'Z')
        .map(|letter| format!("{}:\\", letter as char))
        .filter(|root| Path::new(root).is_dir())
        .map(|name| Entry { name, dir: true, size: 0, modified: None })
        .collect();
    Listing { path: DRIVES.into(), parent: None, entries }
}

/// Lists a directory of this machine, after creating `mkdir` in it. An empty path is the default one.
pub async fn list(path: &str, mkdir: Option<&str>) -> Result<Listing> {
    if cfg!(windows) && path == DRIVES {
        ensure!(mkdir.is_none(), "请先进入一个磁盘");
        return Ok(tokio::task::spawn_blocking(drives).await?);
    }
    let path = if path.is_empty() { home()? } else { PathBuf::from(path) };
    ensure!(path.is_absolute(), "请输入绝对路径");
    if let Some(name) = mkdir {
        check_name(name)?;
        fs::create_dir(path.join(name)).await.context("无法新建文件夹")?;
    }
    let mut entries = Vec::new();
    let mut items = fs::read_dir(&path).await.context("无法读取目录")?;
    while let Some(item) = items.next_entry().await? {
        let Ok(meta) = item.metadata().await else {
            continue;
        };
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if !meta.is_dir() && !meta.is_file() {
            continue;
        }
        entries.push(Entry {
            name,
            dir: meta.is_dir(),
            size: meta.len(),
            modified: meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|time| time.as_secs()),
        });
    }
    entries.sort_by_cached_key(|e| (!e.dir, e.name.to_lowercase()));
    let parent = match path.parent() {
        Some(parent) => Some(parent.to_string_lossy().into_owned()),
        None => cfg!(windows).then(|| DRIVES.to_owned()),
    };
    Ok(Listing {
        path: path.to_string_lossy().into_owned(),
        parent,
        entries,
    })
}

/// Opens a regular file and returns its size.
pub async fn open(dir: &Path, name: &str) -> Result<(fs::File, u64)> {
    check_name(name)?;
    ensure!(dir.is_absolute(), "请先选择文件夹");
    let path = dir.join(name);
    // Checked before opening, because opening a pipe would block.
    ensure!(fs::metadata(&path).await.context("无法读取文件")?.is_file(), "仅支持普通文件");
    let file = fs::File::open(&path).await.context("无法读取文件")?;
    let size = file.metadata().await?.len();
    Ok((file, size))
}

/// An incoming file. It has a temporary name until `publish`, and is deleted when dropped before.
pub struct PartialFile {
    part: PathBuf,
    target: PathBuf,
}

impl PartialFile {
    pub async fn create(dir: &Path, name: &str) -> Result<(Self, fs::File)> {
        check_name(name)?;
        ensure!(dir.is_absolute(), "请先选择文件夹");
        let target = dir.join(name);
        ensure!(!fs::try_exists(&target).await?, "已存在同名文件");
        let part = dir.join(format!(".rcs-{:016x}.part", rand::random::<u64>()));
        let file = fs::File::create_new(&part).await.context("无法写入目标文件夹")?;
        Ok((Self { part, target }, file))
    }

    /// Atomic, and never replaces an existing file, even in a race.
    pub async fn publish(self) -> Result<()> {
        fs::hard_link(&self.part, &self.target)
            .await
            .context("保存失败，请检查同名文件和磁盘硬链接支持")
    }
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.part);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn reject_paths_in_file_names() {
        for invalid in ["", "..", ".", "a/b", r"..\a", "C:other", "stream:alt", "a."] {
            assert!(check_name(invalid).is_err());
        }
        check_name("图片 01.jpg").unwrap();
    }

    #[tokio::test]
    async fn partial_file_never_replaces_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("rcs-part-{:x}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        let (part, mut file) = PartialFile::create(&dir, "a.txt").await.unwrap();
        file.write_all(b"new").await.unwrap();
        file.flush().await.unwrap();
        drop(file);
        std::fs::write(dir.join("a.txt"), b"old").unwrap();
        assert!(part.publish().await.is_err());
        assert!(PartialFile::create(&dir, "a.txt").await.is_err());
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
