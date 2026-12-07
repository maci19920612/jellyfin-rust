//! Atomic login attempt limiter.
//!
//! Every attempt is counted *before* the password is verified, under a single
//! lock, so concurrent bursts cannot overshoot the limits. Three counters are
//! kept: per (username, IP) pair, per IP, and per username.

use std::collections::HashMap;
use std::hash::Hash;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// Entry count above which expired counters are purged.
const PURGE_THRESHOLD: usize = 1024;
/// Hard cap on tracked keys per counter map.
const MAX_ENTRIES: usize = 10_000;

#[derive(Debug, Clone, Copy)]
pub struct LoginLimits {
    pub per_pair: u32,
    pub per_ip: u32,
    pub per_user: u32,
    pub window: Duration,
}

impl Default for LoginLimits {
    fn default() -> Self {
        Self {
            per_pair: 10,
            per_ip: 30,
            per_user: 100,
            window: Duration::from_secs(60),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimited {
    pub retry_after_secs: u64,
}

/// Fixed-size digest of a normalized (trimmed, lowercased) username, so memory
/// per tracked key does not depend on the attacker-controlled name length.
type UserKey = [u8; 32];

fn user_key(username: &str) -> UserKey {
    Sha256::digest(username.trim().to_lowercase().as_bytes()).into()
}

/// Key for the pair and IP counters: an IPv4-mapped IPv6 address counts as its IPv4
/// address, and IPv6 addresses count per /64, the smallest block a host is usually given,
/// so one host cannot get fresh tries by rotating addresses within it.
fn limiter_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
        v4 => v4,
    }
}

type Counter<K> = HashMap<K, (u32, Instant)>;

#[derive(Default)]
struct Counters {
    pairs: Counter<(UserKey, IpAddr)>,
    ips: Counter<IpAddr>,
    users: Counter<UserKey>,
}

pub struct LoginLimiter {
    limits: LoginLimits,
    counters: Mutex<Counters>,
}

/// Proof that an attempt was counted. Dropping it keeps the attempt counted.
#[must_use = "call succeed() on successful login"]
pub struct LoginTicket<'a> {
    limiter: &'a LoginLimiter,
    user: UserKey,
    ip: IpAddr,
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self::new(LoginLimits::default())
    }
}

/// Seconds until `key` is allowed again if its live count has reached `max`.
fn blocked_for<K: Hash + Eq>(
    map: &Counter<K>,
    key: &K,
    max: u32,
    now: Instant,
    window: Duration,
) -> Option<u64> {
    let (count, start) = map.get(key)?;
    let age = now.saturating_duration_since(*start);
    if age >= window || *count < max {
        return None;
    }
    Some(window.saturating_sub(age).as_secs().max(1))
}

fn bump<K: Hash + Eq + Clone>(map: &mut Counter<K>, key: &K, now: Instant, window: Duration) {
    if map.len() >= PURGE_THRESHOLD {
        map.retain(|_, (_, start)| now.saturating_duration_since(*start) < window);
    }
    // Full: drop the entry with the fewest attempts (the oldest of those), so a flood of new
    // keys evicts its own entries rather than the counter of the account under attack.
    if map.len() >= MAX_ENTRIES && !map.contains_key(key) {
        if let Some(victim) = map
            .iter()
            .min_by_key(|(_, (count, start))| (*count, *start))
            .map(|(k, _)| k.clone())
        {
            map.remove(&victim);
        }
    }
    let entry = map.entry(key.clone()).or_insert((0, now));
    if now.saturating_duration_since(entry.1) >= window {
        *entry = (1, now);
    } else {
        entry.0 = entry.0.saturating_add(1);
    }
}

fn refund<K: Hash + Eq>(map: &mut Counter<K>, key: &K) {
    if let Some(entry) = map.get_mut(key) {
        entry.0 = entry.0.saturating_sub(1);
        if entry.0 == 0 {
            map.remove(key);
        }
    }
}

impl LoginLimiter {
    pub fn new(limits: LoginLimits) -> Self {
        Self {
            limits,
            counters: Mutex::new(Counters::default()),
        }
    }

    pub fn try_begin(&self, username: &str, ip: IpAddr) -> Result<LoginTicket<'_>, RateLimited> {
        self.try_begin_at(username, ip, Instant::now())
    }

    /// Same as `try_begin` with an injectable clock (for tests).
    #[doc(hidden)]
    pub fn try_begin_at(
        &self,
        username: &str,
        ip: IpAddr,
        now: Instant,
    ) -> Result<LoginTicket<'_>, RateLimited> {
        let user = user_key(username);
        let ip = limiter_key(ip);
        let l = &self.limits;
        let mut c = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        let pair_key = (user, ip);

        let blocked = [
            blocked_for(&c.pairs, &pair_key, l.per_pair, now, l.window),
            blocked_for(&c.ips, &ip, l.per_ip, now, l.window),
            blocked_for(&c.users, &user, l.per_user, now, l.window),
        ]
        .into_iter()
        .flatten()
        .max();
        if let Some(retry_after_secs) = blocked {
            return Err(RateLimited { retry_after_secs });
        }

        bump(&mut c.pairs, &pair_key, now, l.window);
        bump(&mut c.ips, &ip, now, l.window);
        bump(&mut c.users, &user, now, l.window);
        Ok(LoginTicket {
            limiter: self,
            user,
            ip,
        })
    }
}

impl LoginTicket<'_> {
    /// Successful login: clears the pair counter and refunds this attempt on
    /// the IP and user counters.
    pub fn succeed(self) {
        let mut c = self
            .limiter
            .counters
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        c.pairs.remove(&(self.user, self.ip));
        refund(&mut c.ips, &self.ip);
        refund(&mut c.users, &self.user);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn pair_limit_blocks_eleventh_attempt() {
        let l = LoginLimiter::default();
        for _ in 0..10 {
            assert!(l.try_begin("alice", ip("192.0.2.1")).is_ok());
        }
        assert!(l.try_begin("alice", ip("192.0.2.1")).is_err());
        assert!(l.try_begin("ALICE ", ip("192.0.2.1")).is_err());
    }

    #[test]
    fn per_ip_limit_spans_usernames() {
        let l = LoginLimiter::default();
        for i in 0..30 {
            assert!(l.try_begin(&format!("user{i}"), ip("192.0.2.1")).is_ok());
        }
        assert!(l.try_begin("user30", ip("192.0.2.1")).is_err());
    }

    #[test]
    fn other_ip_not_locked_by_pair_limit() {
        let l = LoginLimiter::default();
        for _ in 0..10 {
            let _ = l.try_begin("alice", ip("192.0.2.1"));
        }
        assert!(l.try_begin("alice", ip("192.0.2.1")).is_err());
        assert!(l.try_begin("alice", ip("198.51.100.1")).is_ok());
    }

    #[test]
    fn success_clears_pair() {
        let l = LoginLimiter::default();
        for _ in 0..9 {
            let _ = l.try_begin("alice", ip("192.0.2.1")).unwrap();
        }
        l.try_begin("alice", ip("192.0.2.1")).unwrap().succeed();
        for _ in 0..10 {
            assert!(l.try_begin("alice", ip("192.0.2.1")).is_ok());
        }
    }

    #[test]
    fn long_usernames_use_fixed_size_keys() {
        let huge = "A".repeat(500_000);
        assert_eq!(user_key(&huge).len(), 32);
        assert_eq!(user_key(&format!("  {huge}\n")), user_key(&huge.to_lowercase()));
        assert_ne!(user_key("alice"), user_key("bob"));
        let l = LoginLimiter::default();
        for _ in 0..10 {
            assert!(l.try_begin(&huge, ip("192.0.2.1")).is_ok());
        }
        // Same name ignoring case and surrounding whitespace hits the same counter.
        assert!(l
            .try_begin(&format!(" {} ", huge.to_lowercase()), ip("192.0.2.1"))
            .is_err());
    }

    #[test]
    fn ipv6_counts_per_slash64() {
        let l = LoginLimiter::default();
        for i in 1..=30 {
            assert!(l.try_begin(&format!("user{i}"), ip(&format!("2001:db8::{i:x}"))).is_ok());
        }
        assert!(l.try_begin("user31", ip("2001:db8::ffff:1")).is_err());
        assert!(l.try_begin("user31", ip("2001:db8:0:1::1")).is_ok());

        // The pair counter too: the next address in the same /64 does not get fresh tries.
        let l = LoginLimiter::default();
        for i in 1..=10 {
            assert!(l.try_begin("alice", ip(&format!("2001:db8::{i:x}"))).is_ok());
        }
        assert!(l.try_begin("alice", ip("2001:db8::abcd")).is_err());
    }

    #[test]
    fn ipv4_mapped_ipv6_counts_as_ipv4() {
        let l = LoginLimiter::default();
        for _ in 0..10 {
            assert!(l.try_begin("alice", ip("192.0.2.1")).is_ok());
        }
        assert!(l.try_begin("alice", ip("::ffff:192.0.2.1")).is_err());
    }

    #[test]
    fn overflow_evicts_the_lowest_count_not_the_oldest() {
        let l = LoginLimiter::new(LoginLimits {
            per_pair: 10,
            per_ip: u32::MAX,
            per_user: 5,
            window: Duration::from_secs(60),
        });
        let t0 = Instant::now();
        for i in 1..=5 {
            let _ = l.try_begin_at("alice", ip(&format!("198.51.100.{i}")), t0).unwrap();
        }
        assert!(l.try_begin_at("alice", ip("198.51.100.6"), t0).is_err());
        // A flood of other names fills the user map past its cap.
        let t1 = t0 + Duration::from_secs(1);
        for i in 0..MAX_ENTRIES {
            let _ = l.try_begin_at(&format!("flood{i}"), ip("203.0.113.1"), t1).unwrap();
        }
        let t2 = t0 + Duration::from_secs(2);
        assert!(l.try_begin_at("alice", ip("198.51.100.7"), t2).is_err());
    }

    #[test]
    fn window_resets() {
        let l = LoginLimiter::default();
        let t0 = Instant::now();
        for _ in 0..10 {
            let _ = l.try_begin_at("alice", ip("192.0.2.1"), t0).unwrap();
        }
        let err = l.try_begin_at("alice", ip("192.0.2.1"), t0).err().unwrap();
        assert!((1..=60).contains(&err.retry_after_secs));
        assert!(l
            .try_begin_at("alice", ip("192.0.2.1"), t0 + Duration::from_secs(61))
            .is_ok());
    }
}
