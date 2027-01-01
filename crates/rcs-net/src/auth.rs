//! Proves to the other side that this one knows the connection password, without sending it.
//!
//! Hosts use self-signed certificates and anybody may claim a device ID at the relay, so a client
//! cannot tell who answers. Both proofs therefore depend on the secrets of this very TLS
//! connection: whoever sits in between can neither read the password nor pass a proof on.
use crate::failure::{ConnectFailure, FailureKind};
use anyhow::{anyhow, Result};
use quinn::Connection;
use ring::{hmac, pbkdf2};
use std::{future::Future, num::NonZeroU32};

/// Published in this repository, so it protects nothing.
const DEFAULT_PASSWORD: &str = "dev-secret";
/// Slows down guessing the password from a proof.
const ROUNDS: NonZeroU32 = NonZeroU32::new(100_000).unwrap();

#[derive(Clone)]
pub(crate) struct Password {
    text: String,
    /// `None` for the default password. That one is sent as it is, which older versions expect.
    key: Option<hmac::Key>,
}

impl Password {
    pub fn new(text: &str) -> Self {
        let key = (text != DEFAULT_PASSWORD).then(|| {
            let mut key = [0; 32];
            pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, ROUNDS, b"rcs-connection-password", text.as_bytes(), &mut key);
            hmac::Key::new(hmac::HMAC_SHA256, &key)
        });
        Self { text: text.into(), key }
    }

    /// Runs `connect` meanwhile. Off the async threads, because the key takes long to compute.
    pub async fn new_during<T>(text: &str, connect: impl Future<Output = Result<T>>) -> Result<(Self, T)> {
        let text = text.to_owned();
        let password = tokio::task::spawn_blocking(move || Self::new(&text));
        let connected = connect.await?;
        Ok((password.await?, connected))
    }

    pub fn is_private(&self) -> bool {
        self.key.is_some() && !self.text.is_empty()
    }

    /// What a client sends in place of the password.
    pub fn client_proof(&self, conn: &Connection) -> Result<String> {
        match &self.key {
            None => Ok(self.text.clone()),
            Some(key) => Ok(to_hex(hmac::sign(key, &message(conn, "client")?).as_ref())),
        }
    }

    pub fn accepts_client(&self, conn: &Connection, proof: &str) -> bool {
        match &self.key {
            None => proof == self.text,
            Some(_) => self.is_private() && self.verify(conn, "client", proof),
        }
    }

    /// The host's answer to a client it accepted.
    pub fn host_proof(&self, conn: &Connection) -> Result<Option<String>> {
        let Some(key) = &self.key else { return Ok(None) };
        Ok(Some(to_hex(hmac::sign(key, &message(conn, "host")?).as_ref())))
    }

    pub fn check_host(&self, conn: &Connection, proof: Option<&str>) -> Result<()> {
        if self.key.is_none() || proof.is_some_and(|proof| self.verify(conn, "host", proof)) {
            return Ok(());
        }
        conn.close(1u32.into(), b"host not verified");
        let message = "host identity not verified: 对方不知道连接密码，可能不是你的设备";
        Err(ConnectFailure::new(FailureKind::HostNotVerified, message).into())
    }

    fn verify(&self, conn: &Connection, side: &str, proof: &str) -> bool {
        let (Some(key), Some(proof), Ok(message)) = (&self.key, from_hex(proof), message(conn, side)) else {
            return false;
        };
        hmac::verify(key, &message, &proof).is_ok()
    }
}

fn message(conn: &Connection, side: &str) -> Result<Vec<u8>> {
    let mut secret = [0; 32];
    conn.export_keying_material(&mut secret, b"EXPORTER-RCS-password", side.as_bytes())
        .map_err(|_| anyhow!("TLS 密钥导出失败"))?;
    Ok([side.as_bytes(), &secret].concat())
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || text.len() % 2 != 0 {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}
