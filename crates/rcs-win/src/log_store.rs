use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_LINES: usize = 300;

#[derive(Clone, Default)]
pub struct LogStore {
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl LogStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, level: &str, msg: impl AsRef<str>) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let h = (secs / 3600 + 8) % 24;
        let m = (secs / 60) % 60;
        let s = secs % 60;
        let line = format!("[{h:02}:{m:02}:{s:02}] [{level}] {}", msg.as_ref());
        if let Ok(mut guard) = self.lines.lock() {
            if guard.len() >= MAX_LOG_LINES {
                guard.pop_front();
            }
            guard.push_back(line);
        }
    }

    pub fn info(&self, msg: impl AsRef<str>) {
        tracing::info!("{}", msg.as_ref());
        self.push("INFO", msg);
    }

    pub fn warn(&self, msg: impl AsRef<str>) {
        tracing::warn!("{}", msg.as_ref());
        self.push("WARN", msg);
    }

    pub fn error(&self, msg: impl AsRef<str>) {
        tracing::error!("{}", msg.as_ref());
        self.push("ERR ", msg);
    }

    pub fn snapshot(&self) -> Vec<String> {
        self.lines
            .lock()
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.lines.lock() {
            g.clear();
        }
    }
}
