//! Who gets in: the address validation cookie, and fair shares of what a server keeps per
//! address. An address is an IPv4 address or an IPv6 /64, which one host usually has to itself.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use efeengine_platform::time::Instant;

use super::wire::Cookie;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Source(u128);

impl Source {
    pub fn of(addr: SocketAddr) -> Self {
        let v6 = match addr.ip() {
            IpAddr::V4(ip) => ip.to_ipv6_mapped(),
            IpAddr::V6(ip) => ip,
        };
        match v6.to_ipv4_mapped() {
            Some(_) => Self(u128::from(v6)),
            None => Self(u128::from(v6) & u128::from(Ipv6Addr::new(0xffff, 0xffff, 0xffff, 0xffff, 0, 0, 0, 0))),
        }
    }
}

/// Which source has to give up one of its entries so that a source holding `own` gets one more
/// when everything is taken: the one holding the most, if it stays at least as large as the
/// newcomer becomes.
pub fn yielding(held: impl IntoIterator<Item = (Source, usize)>, own: usize) -> Option<Source> {
    held.into_iter().max_by_key(|&(source, n)| (n, source)).filter(|&(_, n)| n > own + 1).map(|(source, _)| source)
}

/// How long accepted cookies are remembered, and how many of one source and of all.
#[derive(Clone, Copy)]
pub struct Room {
    pub lifetime: Duration,
    pub per_source: usize,
    pub total: usize,
}

/// Accepted cookies of one source, remembered until they expire.
#[derive(Default)]
struct Used {
    cookies: Vec<(u64, Cookie)>,
    /// Cookies issued up to here are refused: one of them was forgotten to make room.
    floor: Option<u64>,
}

pub struct Cookies {
    secret: [u8; 32],
    started: Instant,
    used: HashMap<Source, Used>,
}

impl Cookies {
    pub fn new(secret: [u8; 32]) -> Self {
        Self { secret, started: Instant::now(), used: HashMap::new() }
    }

    /// The time written into cookies: milliseconds since the server started.
    pub fn time(&self, now: Instant) -> u64 {
        (now - self.started).as_millis() as u64
    }

    pub fn cookie(&self, addr: SocketAddr, nonce: u64, issued: u64) -> Cookie {
        let ip = match addr.ip() {
            IpAddr::V4(ip) => ip.to_ipv6_mapped(),
            IpAddr::V6(ip) => ip,
        };
        let mut hasher = blake3::Hasher::new_keyed(&self.secret);
        hasher.update(&ip.octets());
        hasher.update(&addr.port().to_le_bytes());
        hasher.update(&nonce.to_le_bytes());
        hasher.update(&issued.to_le_bytes());
        let mut cookie = Cookie::default();
        hasher.finalize_xof().fill(&mut cookie);
        cookie
    }

    /// How old the cookie is, if this server made it for this address and it has not expired.
    pub fn age(&self, addr: SocketAddr, nonce: u64, issued: u64, cookie: Cookie, now: Instant, lifetime: Duration) -> Option<Duration> {
        let expected = self.cookie(addr, nonce, issued);
        // no early exit, so timing does not tell how much of a guess was right
        let differs = expected.iter().zip(cookie).fold(0, |acc, (a, b)| acc | (a ^ b));
        let age = Duration::from_millis(self.time(now).checked_sub(issued)?);
        (differs == 0 && age <= lifetime).then_some(age)
    }

    /// Mark an accepted cookie. `false` if it was used before, or its source has no room.
    pub fn spend(&mut self, source: Source, issued: u64, cookie: Cookie, now: Instant, room: Room) -> bool {
        let Room { lifetime, per_source, total } = room;
        let oldest = self.time(now).saturating_sub(lifetime.as_millis() as u64);
        self.used.retain(|_, u| {
            u.cookies.retain(|c| c.0 >= oldest);
            !u.cookies.is_empty()
        });
        let own = self.used.get(&source);
        if own.is_some_and(|u| u.floor.is_some_and(|f| issued <= f) || u.cookies.iter().any(|c| c.1 == cookie)) {
            return false;
        }
        let own = own.map_or(0, |u| u.cookies.len());
        if own >= per_source {
            return false;
        }
        if self.used.values().map(|u| u.cookies.len()).sum::<usize>() >= total {
            let Some(from) = yielding(self.used.iter().map(|(&s, u)| (s, u.cookies.len())), own) else { return false };
            if let Some(u) = self.used.get_mut(&from)
                && let Some(at) = (0..u.cookies.len()).min_by_key(|&i| u.cookies[i].0)
            {
                let (forgotten, _) = u.cookies.swap_remove(at);
                u.floor = u.floor.max(Some(forgotten));
            }
        }
        self.used.entry(source).or_default().cookies.push((issued, cookie));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(addr: &str) -> Source {
        Source::of(addr.parse().unwrap())
    }

    #[test]
    fn an_ipv6_network_is_one_source() {
        assert_eq!(source("[2001:db8:1:2::1]:5"), source("[2001:db8:1:2:ffff::9]:6"));
        assert_ne!(source("[2001:db8:1:2::1]:5"), source("[2001:db8:1:3::1]:5"));
        assert_ne!(source("10.0.0.1:5"), source("10.0.0.2:5"));
        assert_eq!(source("10.0.0.1:5"), source("[::ffff:10.0.0.1]:6"));
    }

    #[test]
    fn a_full_table_takes_from_the_largest_and_stays_replay_safe() {
        let mut c = Cookies::new([1; 32]);
        let now = c.started + Duration::from_secs(1);
        let room = Room { lifetime: Duration::from_secs(10), per_source: 4, total: 4 };
        let (a, b, d) = (source("10.0.0.1:1"), source("10.0.0.2:1"), source("10.0.0.3:1"));
        for i in 0..4 {
            assert!(c.spend(a, 100 + i, [i as u8; 16], now, room));
        }
        assert!(!c.spend(a, 200, [9; 16], now, room), "over its own share");
        assert!(c.spend(b, 200, [10; 16], now, room));
        assert!(!c.spend(a, 100, [0; 16], now, room), "the forgotten one is still refused");
        assert!(c.spend(d, 200, [11; 16], now, room));
        // two, one and one: nobody has to give up anything for a second entry
        assert!(!c.spend(b, 201, [12; 16], now, room));
        assert!(c.spend(b, 20_000, [13; 16], now + Duration::from_secs(19), room), "expiry frees room");
    }

    #[test]
    fn yielding_is_fair() {
        let (a, b) = (source("10.0.0.1:1"), source("10.0.0.2:1"));
        assert_eq!(yielding([(a, 3), (b, 1)], 0), Some(a));
        assert_eq!(yielding([(a, 3), (b, 1)], 1), Some(a));
        assert_eq!(yielding([(a, 2), (b, 2)], 1), None);
        assert_eq!(yielding([(a, 1), (b, 1)], 0), None);
    }
}
