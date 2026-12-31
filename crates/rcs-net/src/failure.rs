//! Why a connection failed or ended, so that nobody has to guess it from texts.
use quinn::ConnectionError;
use std::fmt;

// What hosts close connections with. Older hosts only use 0 and 1.
pub(crate) const CLOSE_NORMAL: u32 = 0;
pub(crate) const CLOSE_UNAUTHORIZED: u32 = 1;
/// The source sent too many wrong passwords.
pub(crate) const CLOSE_LOCKED: u32 = 3;
pub(crate) const CLOSE_LOGIN_TIMEOUT: u32 = 4;
pub(crate) const CLOSE_BAD_LOGIN: u32 = 5;
/// The client keeps the connection open but no longer reads what the host sends.
pub(crate) const CLOSE_STALLED: u32 = 6;
pub(crate) const CLOSE_VERSION: u32 = 7;
/// The user of the host no longer shares it.
pub(crate) const CLOSE_HOST_STOPPED: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    WrongPassword,
    WrongRelayPassword,
    /// The other side does not know the password, so it may be somebody else.
    HostNotVerified,
    /// Too many wrong passwords, at the host or at the relay.
    LockedOut,
    Incompatible,
    /// This side ended it.
    Cancelled,
    /// The relay does not know the device at the moment.
    Offline,
    /// The user of the host stopped sharing it. Older hosts report `HostClosed` instead.
    HostStopped,
    /// The host ended it, for example because it restarts.
    HostClosed,
    /// The network failed, or somebody did not answer in time.
    Interrupted,
    /// Reconnecting took too long.
    GaveUp,
    Unknown,
}

impl FailureKind {
    pub const ALL: [Self; 12] = [
        Self::WrongPassword,
        Self::WrongRelayPassword,
        Self::HostNotVerified,
        Self::LockedOut,
        Self::Incompatible,
        Self::Cancelled,
        Self::Offline,
        Self::HostStopped,
        Self::HostClosed,
        Self::Interrupted,
        Self::GaveUp,
        Self::Unknown,
    ];

    /// Whether the same attempt may work a little later.
    pub fn can_retry(self) -> bool {
        matches!(self, Self::Offline | Self::HostClosed | Self::Interrupted)
    }

    /// The name of the kind in the apps. `ConnectionFailure.Kind` in Swift has the same ones.
    pub fn code(self) -> &'static str {
        match self {
            Self::WrongPassword => "wrongPassword",
            Self::WrongRelayPassword => "wrongRelayPassword",
            Self::HostNotVerified => "hostNotVerified",
            Self::LockedOut => "lockedOut",
            Self::Incompatible => "incompatible",
            Self::Cancelled => "cancelled",
            Self::Offline => "offline",
            Self::HostStopped => "hostStopped",
            Self::HostClosed => "hostClosed",
            Self::Interrupted => "interrupted",
            Self::GaveUp => "gaveUp",
            Self::Unknown => "unknown",
        }
    }

    pub(crate) fn of_connection(err: &ConnectionError) -> Self {
        match err {
            ConnectionError::ApplicationClosed(close) => match u32::try_from(close.error_code.into_inner()) {
                Ok(CLOSE_NORMAL) => Self::HostClosed,
                Ok(CLOSE_UNAUTHORIZED) => Self::WrongPassword,
                Ok(CLOSE_LOCKED) => Self::LockedOut,
                Ok(CLOSE_LOGIN_TIMEOUT | CLOSE_STALLED) => Self::Interrupted,
                Ok(CLOSE_BAD_LOGIN | CLOSE_VERSION) => Self::Incompatible,
                Ok(CLOSE_HOST_STOPPED) => Self::HostStopped,
                _ => Self::Unknown,
            },
            ConnectionError::LocallyClosed => Self::Cancelled,
            ConnectionError::VersionMismatch | ConnectionError::TransportError(_) => Self::Incompatible,
            // The host refuses when too many others are logging in.
            ConnectionError::ConnectionClosed(_)
            | ConnectionError::Reset
            | ConnectionError::TimedOut
            | ConnectionError::CidsExhausted => Self::Interrupted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectFailure {
    pub kind: FailureKind,
    pub message: String,
}

impl fmt::Display for ConnectFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConnectFailure {}

impl ConnectFailure {
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }

    /// Finds the kind in the causes of an error.
    pub fn of(err: &anyhow::Error) -> Self {
        let message = format!("{err:#}");
        let kind = |kind| Self::new(kind, message.clone());
        if let Some(known) = err.chain().find_map(|cause| cause.downcast_ref::<Self>()) {
            return kind(known.kind);
        }
        if let Some(closed) = err.chain().find_map(|cause| cause.downcast_ref::<ConnectionError>()) {
            return kind(FailureKind::of_connection(closed));
        }
        let network = err.chain().any(|cause| {
            cause.is::<std::io::Error>()
                || cause.is::<tokio::time::error::Elapsed>()
                || cause.is::<quinn::ReadExactError>()
                || cause.is::<quinn::WriteError>()
        });
        kind(if network { FailureKind::Interrupted } else { FailureKind::Unknown })
    }

    /// Text and kind in one string, for interfaces that only have a string.
    pub fn coded(&self) -> String {
        format!("[{}] {}", self.kind.code(), self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{anyhow, Context};
    use quinn::{ApplicationClose, VarInt};
    use FailureKind::*;

    fn closed(code: u32) -> anyhow::Error {
        let close = ApplicationClose { error_code: VarInt::from_u32(code), reason: "x".into() };
        ConnectionError::ApplicationClosed(close).into()
    }

    #[test]
    fn only_passing_problems_are_retried() {
        let retried: Vec<_> = FailureKind::ALL.into_iter().filter(|kind| kind.can_retry()).collect();
        assert_eq!(retried, [Offline, HostClosed, Interrupted]);
        let mut codes: Vec<_> = FailureKind::ALL.iter().map(|kind| kind.code()).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), FailureKind::ALL.len());
    }

    #[test]
    fn errors_have_a_kind() {
        let io = || std::io::Error::from(std::io::ErrorKind::NetworkUnreachable);
        for (err, kind) in [
            (closed(CLOSE_NORMAL), HostClosed),
            (closed(CLOSE_UNAUTHORIZED), WrongPassword),
            (closed(CLOSE_LOCKED), LockedOut),
            (closed(CLOSE_LOGIN_TIMEOUT), Interrupted),
            (closed(CLOSE_BAD_LOGIN), Incompatible),
            (closed(CLOSE_STALLED), Interrupted),
            (closed(CLOSE_VERSION), Incompatible),
            (closed(CLOSE_HOST_STOPPED), HostStopped),
            (closed(99), Unknown),
            (ConnectionError::TimedOut.into(), Interrupted),
            (ConnectionError::Reset.into(), Interrupted),
            (ConnectionError::LocallyClosed.into(), Cancelled),
            (ConnectionError::VersionMismatch.into(), Incompatible),
            (io().into(), Interrupted),
            (quinn::ReadExactError::FinishedEarly(3).into(), Interrupted),
            (quinn::WriteError::ConnectionLost(ConnectionError::TimedOut).into(), Interrupted),
            (ConnectFailure::new(HostNotVerified, "x").into(), HostNotVerified),
            (anyhow!("something else"), Unknown),
        ] {
            let text = format!("{err:#}");
            let err = Err::<(), _>(err).context("while connecting").unwrap_err();
            let failure = ConnectFailure::of(&err);
            assert_eq!(failure.kind, kind, "{text}");
            assert!(failure.message.starts_with("while connecting"));
        }
        assert_eq!(ConnectFailure::new(Offline, "a [b]").coded(), "[offline] a [b]");
    }
}
