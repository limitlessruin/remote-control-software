//! The messages and the client's end of a terminal. The shell itself is in `shell`.
use crate::session::write_message;
use anyhow::Result;
use quinn::{RecvStream, SendStream};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(crate) enum Input {
    Data(Vec<u8>),
    Resize { cols: u16, rows: u16 },
}

pub struct Terminal {
    pub(crate) send: SendStream,
    pub(crate) recv: RecvStream,
}

impl Terminal {
    pub async fn input(&mut self, data: Vec<u8>) -> Result<()> {
        write_message(&mut self.send, &Input::Data(data)).await
    }

    pub async fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        write_message(&mut self.send, &Input::Resize { cols, rows }).await
    }

    /// `None` when the shell has ended. Safe to cancel.
    pub async fn output(&mut self) -> Result<Option<Vec<u8>>> {
        let chunk = self.recv.read_chunk(16 * 1024, true).await?;
        Ok(chunk.map(|chunk| chunk.bytes.to_vec()))
    }
}
