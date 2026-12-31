//! Slows down guessing a password.
use std::{
    collections::{hash_map::RandomState, HashMap},
    hash::BuildHasher,
    net::{IpAddr, Ipv6Addr},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub struct Policy {
    /// This many wrong passwords in a row lock a source out.
    pub failures: u32,
    /// Doubles with each further failure.
    pub first_lock: Duration,
    pub max_lock: Duration,
    /// A source is forgotten this long after its last failure. Longer than `max_lock`, because
    /// waiting would otherwise reset the count.
    pub memory: Duration,
    pub max_sources: usize,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            failures: 5,
            first_lock: Duration::from_secs(30),
            max_lock: Duration::from_secs(15 * 60),
            memory: Duration::from_secs(60 * 60),
            max_sources: 4096,
        }
    }
}

struct Record {
    failures: u32,
    last_failure: Instant,
    locked_until: Instant,
    /// Hashes of the latest wrong passwords, where they are known.
    guesses: Vec<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    WrongPassword,
    /// The password was not even checked. Contains the remaining time.
    Locked(Duration),
}

pub type Clock = Box<dyn Fn() -> Instant + Send + Sync>;

pub struct Limiter {
    policy: Policy,
    clock: Clock,
    sources: Mutex<HashMap<IpAddr, Record>>,
    hasher: RandomState,
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new(Policy::default(), Box::new(Instant::now))
    }
}

impl Limiter {
    pub fn new(policy: Policy, clock: Clock) -> Self {
        Self { policy, clock, sources: Mutex::default(), hasher: RandomState::new() }
    }

    /// Runs `verify` unless the source is locked out. Attempts that arrive at the same time take
    /// turns, so they cannot all pass before the first failure counts.
    pub fn attempt(&self, from: IpAddr, verify: impl FnOnce() -> bool) -> Result<(), Refusal> {
        self.attempt_hashed(from, None, verify)
    }

    /// Like [`Self::attempt`], but trying the same wrong password again does not count, because
    /// nothing is learned from it.
    pub fn attempt_guess(&self, from: IpAddr, guess: &str, verify: impl FnOnce() -> bool) -> Result<(), Refusal> {
        self.attempt_hashed(from, Some(self.hasher.hash_one(guess)), verify)
    }

    fn attempt_hashed(&self, from: IpAddr, guess: Option<u64>, verify: impl FnOnce() -> bool) -> Result<(), Refusal> {
        let source = source(from);
        let mut sources = self.sources.lock().unwrap_or_else(PoisonError::into_inner);
        let now = (self.clock)();
        // Refused attempts do not extend the lock, so a client that keeps retrying gets in again.
        if let Some(record) = sources.get(&source).filter(|r| now < r.locked_until) {
            return Err(Refusal::Locked(record.locked_until - now));
        }
        if verify() {
            sources.remove(&source);
            return Ok(());
        }
        let known = |record: &Record| guess.is_some_and(|guess| record.guesses.contains(&guess));
        if sources.get(&source).is_some_and(|record| known(record) && !self.is_over(record, now)) {
            return Err(Refusal::WrongPassword);
        }
        if !sources.contains_key(&source) {
            self.make_room(&mut sources, now);
        }
        let new = Record { failures: 0, last_failure: now, locked_until: now, guesses: Vec::new() };
        let record = sources.entry(source).or_insert(new);
        if self.is_over(record, now) {
            record.failures = 0;
            record.guesses.clear();
        }
        if let Some(guess) = guess {
            if record.guesses.len() >= self.policy.failures as usize {
                record.guesses.remove(0);
            }
            record.guesses.push(guess);
        }
        record.failures = record.failures.saturating_add(1);
        record.last_failure = now;
        if let Some(further) = record.failures.checked_sub(self.policy.failures) {
            let lock = self.policy.first_lock.saturating_mul(1 << further.min(20));
            record.locked_until = now + lock.min(self.policy.max_lock);
        }
        Err(Refusal::WrongPassword)
    }

    fn is_over(&self, record: &Record, now: Instant) -> bool {
        now.saturating_duration_since(record.last_failure) >= self.policy.memory
    }

    fn make_room(&self, sources: &mut HashMap<IpAddr, Record>, now: Instant) {
        sources.retain(|_, record| !self.is_over(record, now));
        while sources.len() >= self.policy.max_sources.max(1) {
            // Sources that are not locked out go first, so filling the table does not easily
            // lift a lock.
            let Some(oldest) = sources
                .iter()
                .min_by_key(|(_, r)| (r.locked_until.max(now), r.last_failure))
                .map(|(source, _)| *source)
            else {
                return;
            };
            sources.remove(&oldest);
        }
    }

    #[cfg(test)]
    pub fn sources(&self) -> usize {
        self.sources.lock().unwrap().len()
    }
}

/// What counts as one source. An IPv6 user usually has a whole /64 network to pick addresses from.
pub fn source(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(ip) => Ipv6Addr::from(u128::from(ip) >> 64 << 64).into(),
        v4 => v4,
    }
}

/// How long a lock still lasts, for people.
pub fn wait_text(wait: Duration) -> String {
    let seconds = wait.as_millis().div_ceil(1000);
    if seconds > 90 { format!("{} 分钟", seconds.div_ceil(60)) } else { format!("{seconds} 秒") }
}

/// For tests: a clock that only moves when told to.
pub fn manual_clock() -> (Arc<Mutex<Instant>>, Clock) {
    let time = Arc::new(Mutex::new(Instant::now()));
    let read = time.clone();
    (time, Box::new(move || *read.lock().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Refusal::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    /// `n` wrong passwords, all of which are checked.
    fn fail(limiter: &Limiter, from: &str, n: u32) {
        for _ in 0..n {
            assert_eq!(limiter.attempt(ip(from), || false), Err(WrongPassword), "{from}");
        }
    }

    fn lock_of(limiter: &Limiter, from: &str) -> Option<Duration> {
        match limiter.attempt(ip(from), || panic!("the password was checked")) {
            Err(Locked(wait)) => Some(wait),
            _ => None,
        }
    }

    #[test]
    fn locks_grow_and_end() {
        let (time, clock) = manual_clock();
        let limiter = Limiter::new(Policy::default(), clock);
        fail(&limiter, "10.0.0.1", 5);
        for expected in [30, 60, 120, 240, 480, 900, 900] {
            let expected = expected * SECOND;
            assert_eq!(lock_of(&limiter, "10.0.0.1"), Some(expected));
            // Trying again meanwhile does not extend it.
            *time.lock().unwrap() += expected - SECOND;
            assert_eq!(lock_of(&limiter, "10.0.0.1"), Some(SECOND));
            *time.lock().unwrap() += SECOND;
            fail(&limiter, "10.0.0.1", 1);
        }
        *time.lock().unwrap() += Policy::default().max_lock;
        assert_eq!(limiter.attempt(ip("10.0.0.1"), || true), Ok(()));
        assert_eq!(limiter.sources(), 0);
    }

    #[test]
    fn success_and_time_clear_the_count() {
        let (time, clock) = manual_clock();
        let limiter = Limiter::new(Policy::default(), clock);
        for _ in 0..3 {
            fail(&limiter, "10.0.0.1", 4);
            assert_eq!(limiter.attempt(ip("10.0.0.1"), || true), Ok(()));
        }
        fail(&limiter, "10.0.0.1", 4);
        *time.lock().unwrap() += Policy::default().memory;
        fail(&limiter, "10.0.0.1", 4);
        assert_eq!(limiter.attempt(ip("10.0.0.1"), || true), Ok(()));
    }

    #[test]
    fn repeating_a_wrong_password_is_one_guess() {
        let (time, clock) = manual_clock();
        let limiter = Limiter::new(Policy::default(), clock);
        let guess = |guess: &str| limiter.attempt_guess(ip("10.0.0.1"), guess, || guess == "right");
        // Several devices with outdated passwords do not lock out the others.
        for _ in 0..100 {
            for old in ["a", "b", "c", "d"] {
                assert_eq!(guess(old), Err(WrongPassword));
            }
        }
        assert_eq!(guess("right"), Ok(()));
        for n in 0..5 {
            assert_eq!(guess(&n.to_string()), Err(WrongPassword));
        }
        assert!(matches!(guess("right"), Err(Locked(_))));
        *time.lock().unwrap() += Policy::default().first_lock;
        assert_eq!(guess("4"), Err(WrongPassword));
        assert_eq!(guess("5"), Err(WrongPassword));
        assert_eq!(guess("right"), Err(Locked(2 * Policy::default().first_lock)));
        assert!(limiter.sources.lock().unwrap().values().all(|record| record.guesses.len() <= 5));
    }

    #[test]
    fn the_wait_is_rounded_up() {
        let text = |ms| wait_text(Duration::from_millis(ms));
        assert_eq!((text(1), text(30_000)), ("1 秒".into(), "30 秒".into()));
        assert_eq!((text(90_001), text(900_000)), ("2 分钟".into(), "15 分钟".into()));
    }

    #[test]
    fn an_ipv6_network_is_one_source() {
        let limiter = Limiter::default();
        for i in 1..=5 {
            fail(&limiter, &format!("2408:1:2:3:{i}::{i}"), 1);
        }
        assert_eq!(limiter.sources(), 1);
        assert!(lock_of(&limiter, "2408:1:2:3:ffff:ffff:ffff:ffff").is_some());
        fail(&limiter, "2408:1:2:4::1", 1);
    }

    #[test]
    fn mapped_ipv4_addresses_are_ipv4() {
        let limiter = Limiter::default();
        fail(&limiter, "::ffff:10.0.0.1", 3);
        fail(&limiter, "10.0.0.1", 2);
        assert!(lock_of(&limiter, "10.0.0.1").is_some());
        assert!(lock_of(&limiter, "::ffff:10.0.0.1").is_some());
        // Unlike IPv6 neighbours, and not all in ::/64.
        fail(&limiter, "::ffff:10.0.0.2", 1);
        fail(&limiter, "::1", 1);
        assert_eq!(limiter.sources(), 3);
    }

    #[test]
    fn the_table_stays_small_and_keeps_locks() {
        let (time, clock) = manual_clock();
        let limiter = Limiter::new(Policy { max_sources: 8, ..Policy::default() }, clock);
        fail(&limiter, "10.0.0.1", 5);
        for i in 0..1000u32 {
            *time.lock().unwrap() += Duration::from_millis(1);
            fail(&limiter, &format!("2408:0:0:{i:x}::1"), 1);
            assert!(limiter.sources() <= 8);
        }
        assert!(lock_of(&limiter, "10.0.0.1").is_some());
        // Even if all of them are locked out, a new source finds room.
        for i in 0..20 {
            fail(&limiter, &format!("10.0.1.{i}"), 5);
        }
        assert_eq!(limiter.sources(), 8);
        *time.lock().unwrap() += Policy::default().memory;
        fail(&limiter, "10.0.0.3", 1);
        assert_eq!(limiter.sources(), 1);
    }

    #[test]
    fn attempts_at_the_same_time_are_counted_one_by_one() {
        let limiter = Limiter::default();
        let checked = std::sync::atomic::AtomicU32::new(0);
        std::thread::scope(|scope| {
            for _ in 0..32 {
                scope.spawn(|| {
                    limiter.attempt(ip("10.0.0.1"), || {
                        checked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        std::thread::sleep(Duration::from_millis(1));
                        false
                    })
                });
            }
        });
        assert_eq!(checked.into_inner(), Policy::default().failures);
    }
}
