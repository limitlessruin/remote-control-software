//! Brings a session back after the network failed for a moment.
use crate::failure::{ConnectFailure, FailureKind};
use std::{future::Future, time::Duration};
use tokio::time::{sleep, timeout, Instant};

/// `ReconnectPolicy` in the Apple client does the same.
#[derive(Debug, Clone, Copy)]
pub struct ReconnectPolicy {
    /// Before the first attempt. Doubles until `max_delay`.
    pub first_delay: Duration,
    pub max_delay: Duration,
    /// For one attempt.
    pub patience: Duration,
    /// For everything.
    pub limit: Duration,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            first_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(4),
            patience: Duration::from_secs(10),
            limit: Duration::from_secs(30),
        }
    }
}

impl ReconnectPolicy {
    /// How long to wait before the next attempt. `None` means to stop.
    pub fn delay(&self, last: FailureKind, attempts: u32, elapsed: Duration) -> Option<Duration> {
        if !last.can_retry() {
            return None;
        }
        let delay = self.first_delay.saturating_mul(1 << attempts.min(16)).min(self.max_delay);
        (elapsed + delay < self.limit).then_some(delay)
    }

    /// Calls `connect` until it works or there is no point in going on. Dropping the future stops
    /// at once.
    pub async fn run<T, Attempt>(
        &self,
        lost: ConnectFailure,
        mut connect: impl FnMut() -> Attempt,
    ) -> Result<T, ConnectFailure>
    where
        Attempt: Future<Output = anyhow::Result<T>>,
    {
        let start = Instant::now();
        let (mut last, mut attempts) = (lost, 0);
        while let Some(delay) = self.delay(last.kind, attempts, start.elapsed()) {
            sleep(delay).await;
            attempts += 1;
            let patience = self.patience.min(self.limit.saturating_sub(start.elapsed()));
            match timeout(patience, connect()).await {
                Ok(Ok(connected)) => return Ok(connected),
                Ok(Err(err)) => last = ConnectFailure::of(&err),
                Err(_) => last = ConnectFailure::new(FailureKind::Interrupted, "对方没有及时回应"),
            }
        }
        if last.kind.can_retry() {
            last = ConnectFailure::new(
                // That the device is offline says more than that it took too long.
                if last.kind == FailureKind::Offline { last.kind } else { FailureKind::GaveUp },
                format!("自动重连没有成功：{}", last.message),
            );
        }
        Err(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use FailureKind::*;

    fn failure(kind: FailureKind) -> ConnectFailure {
        ConnectFailure::new(kind, "x")
    }

    /// Reconnects while each attempt fails with `kind`. Returns when they started, in seconds.
    async fn attempts(kind: FailureKind, takes: Duration) -> (Vec<u64>, ConnectFailure, Duration) {
        let start = Instant::now();
        let times = RefCell::new(Vec::new());
        let result = ReconnectPolicy::default()
            .run::<(), _>(failure(Interrupted), || async {
                times.borrow_mut().push(start.elapsed().as_secs());
                sleep(takes).await;
                Err(failure(kind).into())
            })
            .await;
        (times.into_inner(), result.unwrap_err(), start.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn waits_longer_and_gives_up() {
        let (times, last, took) = attempts(Interrupted, Duration::ZERO).await;
        assert_eq!(times, [1, 3, 7, 11, 15, 19, 23, 27]);
        assert_eq!(last.kind, GaveUp);
        assert!(took < Duration::from_secs(30));
        assert_eq!(attempts(Offline, Duration::ZERO).await.1.kind, Offline);
        // Attempts without an answer end, too.
        let (times, last, took) = attempts(Interrupted, Duration::from_secs(3600)).await;
        assert_eq!((times, last.kind), (vec![1, 13, 27], GaveUp));
        assert!((29..=30).contains(&took.as_secs()), "{took:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn stops_at_once_if_trying_again_is_pointless() {
        for kind in FailureKind::ALL.into_iter().filter(|kind| !kind.can_retry()) {
            let (times, last, _) = attempts(kind, Duration::ZERO).await;
            assert_eq!((times, last.kind), (vec![1], kind));
            // And does not even begin if the session ended that way.
            let begun = Cell::new(false);
            let connect = || async {
                begun.set(true);
                Ok(())
            };
            let result = ReconnectPolicy::default().run(failure(kind), connect).await;
            assert_eq!((result.unwrap_err().kind, begun.get()), (kind, false));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_it_stops_at_once() {
        let count = Cell::new(0);
        let policy = ReconnectPolicy::default();
        let run = policy.run::<(), _>(failure(Interrupted), || async {
            count.set(count.get() + 1);
            Err(failure(Interrupted).into())
        });
        assert!(timeout(Duration::from_secs(5), run).await.is_err());
        assert_eq!(count.get(), 2);
        sleep(Duration::from_secs(60)).await;
        assert_eq!(count.get(), 2);
    }
}
