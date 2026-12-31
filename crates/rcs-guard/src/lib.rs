//! Protects a password that anybody on the internet may try. Used by hosts and by the relay, which
//! is why it depends on nothing else.
mod limiter;
mod waiting;

pub use limiter::{manual_clock, source, wait_text, Clock, Limiter, Policy, Refusal};
pub use waiting::{Entry, Place, WaitingRoom};
