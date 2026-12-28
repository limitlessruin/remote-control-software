use anyhow::{Context, Result};
use std::sync::Mutex;
use std::time::Duration;
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;

/// Maximum UTF-8 byte length synced over the control channel (safely below the 4 MiB control frame cap).
pub const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;

#[derive(Debug, Default)]
struct SyncState {
    last_seq: u32,
    last_text: Option<String>,
}

enum ReadOutcome {
    Text(String),
    NonText,
    Busy,
}

/// Bidirectional clipboard synchronizer with Win32 sequence-number polling and echo suppression.
pub struct ClipboardSync {
    state: Mutex<SyncState>,
}

impl ClipboardSync {
    pub fn new() -> Self {
        let seq = unsafe { GetClipboardSequenceNumber() };
        let initial_text = match read_system_clipboard_text() {
            ReadOutcome::Text(t) => Some(t),
            ReadOutcome::NonText | ReadOutcome::Busy => None,
        };
        Self {
            state: Mutex::new(SyncState {
                last_seq: seq,
                last_text: initial_text,
            }),
        }
    }

    /// Re-sync baseline to the current system clipboard without emitting a change event.
    pub fn refresh_baseline(&self) {
        let seq = unsafe { GetClipboardSequenceNumber() };
        let Ok(mut st) = self.state.lock() else {
            return;
        };
        if seq == st.last_seq {
            return;
        }
        match read_system_clipboard_text() {
            ReadOutcome::Text(t) => {
                st.last_seq = seq;
                st.last_text = Some(t);
            }
            ReadOutcome::NonText => {
                st.last_seq = seq;
                st.last_text = None;
            }
            ReadOutcome::Busy => {
                // Retry on next tick without losing the sequence number change.
            }
        }
    }

    /// Check if the local Windows clipboard text changed since the last poll or remote apply.
    /// Returns `Some(text)` only for genuinely new non-empty text within `MAX_CLIPBOARD_BYTES`.
    pub fn poll_local_change(&self) -> Option<String> {
        let seq = unsafe { GetClipboardSequenceNumber() };
        let mut st = self.state.lock().ok()?;
        if seq == st.last_seq {
            return None;
        }

        let text = match read_system_clipboard_text() {
            ReadOutcome::Text(t) => {
                st.last_seq = seq;
                t
            }
            ReadOutcome::NonText => {
                st.last_seq = seq;
                return None;
            }
            ReadOutcome::Busy => {
                // Another app holds the clipboard briefly; retry next tick.
                return None;
            }
        };

        if !should_sync_text(&text, st.last_text.as_deref()) {
            return None;
        }
        st.last_text = Some(text.clone());
        Some(text)
    }

    /// Apply text received from the remote peer to the local Windows clipboard,
    /// recording the updated sequence number and text to prevent echo loops.
    /// Returns `Ok(true)` if the local clipboard was updated, `Ok(false)` if skipped as duplicate/invalid.
    pub fn apply_remote(&self, text: &str) -> Result<bool> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("clipboard state mutex poisoned"))?;

        if !should_sync_text(text, st.last_text.as_deref()) {
            return Ok(false);
        }

        let mut last_err = None;
        for attempt in 0..3 {
            match arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text.to_owned())) {
                Ok(()) => {
                    st.last_seq = unsafe { GetClipboardSequenceNumber() };
                    st.last_text = Some(text.to_owned());
                    return Ok(true);
                }
                Err(arboard::Error::ClipboardOccupied) if attempt < 2 => {
                    last_err = Some(arboard::Error::ClipboardOccupied);
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(err) => {
                    last_err = Some(err);
                    break;
                }
            }
        }

        Err(last_err.unwrap()).context("写入 Windows 剪贴板失败")
    }
}

fn read_system_clipboard_text() -> ReadOutcome {
    let mut cb = match arboard::Clipboard::new() {
        Ok(cb) => cb,
        Err(arboard::Error::ClipboardOccupied) => return ReadOutcome::Busy,
        Err(_) => return ReadOutcome::NonText,
    };
    match cb.get_text() {
        Ok(text) => ReadOutcome::Text(text),
        Err(arboard::Error::ClipboardOccupied) => ReadOutcome::Busy,
        Err(_) => ReadOutcome::NonText,
    }
}

fn should_sync_text(text: &str, last_text: Option<&str>) -> bool {
    if text.is_empty() || text.len() > MAX_CLIPBOARD_BYTES {
        return false;
    }
    last_text != Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_and_size_guard_work() {
        assert!(!should_sync_text("", None));
        assert!(should_sync_text("hello", None));
        assert!(!should_sync_text("hello", Some("hello")));
        assert!(should_sync_text("world", Some("hello")));

        let oversized = "a".repeat(MAX_CLIPBOARD_BYTES + 1);
        assert!(!should_sync_text(&oversized, None));

        let exact = "b".repeat(MAX_CLIPBOARD_BYTES);
        assert!(should_sync_text(&exact, None));
    }
}
