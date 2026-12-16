// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The retry and fallback rules of `legacy/src/net/Downloader.cpp`, without any I/O, so they can be
//! tested on their own:
//!
//! - [`RetryPolicy`]: the attempt loop of `Download` (attempts counted only when the network did
//!   not change, the HTTP/2 ⇄ HTTP/1.1 switch after each counted failure (#66), the pause of 2 s
//!   times the attempt number, the immediate retry when the attempt's own address went away).
//! - [`FetchPolicy`]: `FetchText`'s single retry over HTTP/1.1 after a network error.
//! - [`answer`]: what a response status means for a (resumed) download (`Attempt`).
//! - [`range_header`], [`check_scheme`]: the request's `Range` header and the HTTPS-only rule.
//!
//! The IPv6 → IPv4 fallback needs no state here: WinHTTP's IPv6 fast fallback (Happy Eyeballs) is
//! set on every session, so a network whose IPv6 leads nowhere connects over IPv4 at once (#66).
use std::time::Duration;

use crate::NetError;

/// What the network did while an attempt ran (the `Watch` of the C++).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkObservation {
    /// Addresses were added or removed, or the connectivity level changed, during the attempt.
    pub changed: bool,
    /// The attempt was ended because the address its connection went out from left this PC.
    pub lost: bool,
    /// Windows reports no network at all now.
    pub offline: bool,
}

/// What to do after a failed attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// No attempts left: fail with the attempt's error.
    GiveUp,
    /// Go on at once (the attempt's address went away and there is a network).
    RetryNow,
    /// Pause up to this long (a network change ends the pause early), then, while Windows reports
    /// no network at all, until there is one; then try again.
    RetryAfter(Duration),
}

/// The decision after a failed attempt, with the lines to log first (in this order:
/// `network_changed`, `retry`, `network_wait`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    /// What to do.
    pub action: Action,
    /// Log IDS_LOG_NETWORK_CHANGED.
    pub network_changed: bool,
    /// Log IDS_LOG_RETRY with (failed attempt, attempts).
    pub retry: Option<(u32, u32)>,
    /// Log IDS_LOG_NETWORK_WAIT.
    pub network_wait: bool,
}

/// The attempt loop of `Download`: up to `attempts` counted attempts, the first over HTTP/2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    attempt: u32,
    attempts: u32,
    http2: bool,
}

impl RetryPolicy {
    /// A loop allowing `attempts` counted attempts (the C++ callers pass 3 or 5).
    #[must_use]
    pub fn new(attempts: u32) -> Self {
        Self {
            attempt: 1,
            attempts,
            http2: true,
        }
    }

    /// The number of the current attempt, from 1.
    #[must_use]
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// Whether the next attempt may use HTTP/2 (false: HTTP/1.1 only).
    #[must_use]
    pub fn http2(&self) -> bool {
        self.http2
    }

    /// After an attempt that failed (or ended before the whole file arrived). An attempt during
    /// which the network changed is not counted: it goes on where it stopped, at once when its own
    /// address went away, and once there is a network again when there was none.
    pub fn after_failure(&mut self, net: NetworkObservation) -> Decision {
        let mut d = Decision {
            action: Action::GiveUp,
            network_changed: false,
            retry: None,
            network_wait: false,
        };
        if net.changed {
            d.network_changed = true;
            if net.lost && !net.offline {
                d.action = Action::RetryNow;
                return d;
            }
        } else {
            if self.attempt >= self.attempts {
                return d;
            }
            d.retry = Some((self.attempt, self.attempts));
            self.attempt += 1;
            self.http2 = !self.http2; // the next attempt over the other protocol: some networks break HTTP/2 (#66)
        }
        d.network_wait = net.offline;
        d.action = Action::RetryAfter(Duration::from_secs(2) * self.attempt);
        d
    }
}

/// `FetchText`: once over HTTP/2, and after a network error once more over HTTP/1.1 (filtering
/// proxies and security software on some networks break HTTP/2, and the request only times out:
/// WinHTTP 12002, #66).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchPolicy {
    tries: u32,
}

impl Default for FetchPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl FetchPolicy {
    /// Before the first try.
    #[must_use]
    pub fn new() -> Self {
        Self { tries: 0 }
    }

    /// Whether to send (another) request, and whether it may use HTTP/2. `last` describes the try
    /// that just failed: `network` false means the server answered (a status, a body too large), so
    /// trying again changes nothing.
    pub fn next(&mut self, last: Option<FetchFailure>) -> Option<bool> {
        let send = match (self.tries, last) {
            (0, _) => Some(true),
            (1, Some(f)) if f.network && !f.stopped => Some(false),
            _ => None,
        };
        if send.is_some() {
            self.tries += 1;
        }
        send
    }
}

/// A failed `FetchText` try, for [`FetchPolicy::next`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchFailure {
    /// The failure was the network's (no answer), not the server's.
    pub network: bool,
    /// The stop was requested.
    pub stopped: bool,
}

/// What a response status means for an attempt that asked for the bytes from `done` on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Read the body and append it at `done`.
    Continue,
    /// The server ignored the range (200 to a range request): start over from byte 0.
    StartOver,
    /// 416 to a range request: nothing left to send, the attempt succeeds as is.
    NothingLeft,
    /// Any other status: the attempt fails.
    Fail(NetError),
}

/// `Attempt`'s reading of the status: 206 expected for a resumed download, 200 for a new one.
#[must_use]
pub fn answer(done: u64, status: u32) -> Answer {
    if done > 0 && status == 200 {
        Answer::StartOver
    } else if done > 0 && status == 416 {
        Answer::NothingLeft
    } else if status != if done > 0 { 206 } else { 200 } {
        Answer::Fail(NetError::Status { status })
    } else {
        Answer::Continue
    }
}

/// The extra request header asking for the bytes from `from` on; empty for a whole download.
#[must_use]
pub fn range_header(from: u64) -> String {
    if from > 0 {
        format!("Range: bytes={from}-\r\n")
    } else {
        String::new()
    }
}

/// The scheme of an address as `WinHttpCrackUrl` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    /// `https://`.
    Https,
    /// `http://`.
    Http,
    /// Anything else.
    Other,
}

/// HTTPS everywhere; plain HTTP only to this computer (a test server on localhost). Ok(secure).
/// (`Open` in Downloader.cpp; `https` → `http` redirects are refused separately by WinHTTP's
/// redirect policy.)
pub fn check_scheme(scheme: Scheme, host: &str) -> Result<bool, NetError> {
    match scheme {
        Scheme::Https => Ok(true),
        Scheme::Http if is_loopback(host) => Ok(false),
        _ => Err(NetError::HttpsOnly),
    }
}

/// `IsLoopback`: `localhost`, `127.0.0.1`, `[::1]` or `::1`, case-insensitive. Other loopback
/// addresses (127.0.0.2, ...) do not count.
#[must_use]
pub fn is_loopback(host: &str) -> bool {
    let host = host.to_lowercase();
    matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: NetworkObservation = NetworkObservation {
        changed: false,
        lost: false,
        offline: false,
    };

    #[test]
    fn five_attempts_alternating_protocols() {
        let mut p = RetryPolicy::new(5);
        assert!(p.http2());
        let mut protocols = vec![p.http2()];
        for n in 1..5u32 {
            let d = p.after_failure(QUIET);
            assert_eq!(d.retry, Some((n, 5)));
            assert_eq!(d.action, Action::RetryAfter(Duration::from_secs(2 * u64::from(n + 1))));
            assert!(!d.network_changed && !d.network_wait);
            protocols.push(p.http2());
        }
        assert_eq!(protocols, [true, false, true, false, true]);
        assert_eq!(p.attempt(), 5);
        let last = p.after_failure(QUIET);
        assert_eq!(last.action, Action::GiveUp);
        assert_eq!(last.retry, None);
    }

    #[test]
    fn single_attempt_gives_up_at_once() {
        let mut p = RetryPolicy::new(1);
        assert_eq!(p.after_failure(QUIET).action, Action::GiveUp);
        let mut zero = RetryPolicy::new(0);
        assert_eq!(zero.after_failure(QUIET).action, Action::GiveUp);
    }

    #[test]
    fn network_change_is_not_counted() {
        let mut p = RetryPolicy::new(2);
        let changed = NetworkObservation { changed: true, ..QUIET };
        for _ in 0..10 {
            let d = p.after_failure(changed);
            assert!(d.network_changed);
            assert_eq!(d.retry, None);
            assert_eq!(d.action, Action::RetryAfter(Duration::from_secs(2)));
        }
        assert_eq!(p.attempt(), 1);
        assert!(p.http2(), "an uncounted attempt keeps the protocol");
    }

    #[test]
    fn lost_address_goes_on_at_once_unless_offline() {
        let mut p = RetryPolicy::new(3);
        let lost = NetworkObservation {
            changed: true,
            lost: true,
            offline: false,
        };
        let d = p.after_failure(lost);
        assert_eq!(d.action, Action::RetryNow);
        assert!(d.network_changed && !d.network_wait);
        let offline = NetworkObservation {
            changed: true,
            lost: true,
            offline: true,
        };
        let d = p.after_failure(offline);
        assert_eq!(d.action, Action::RetryAfter(Duration::from_secs(2)));
        assert!(d.network_changed && d.network_wait);
    }

    #[test]
    fn offline_without_change_still_counts_and_waits() {
        let mut p = RetryPolicy::new(3);
        let d = p.after_failure(NetworkObservation { offline: true, ..QUIET });
        assert_eq!(d.retry, Some((1, 3)));
        assert!(d.network_wait && !d.network_changed);
        assert_eq!(d.action, Action::RetryAfter(Duration::from_secs(4)));
        assert!(!p.http2());
    }

    #[test]
    fn fetch_retries_once_over_http1_after_a_network_error() {
        let mut f = FetchPolicy::new();
        assert_eq!(f.next(None), Some(true));
        assert_eq!(
            f.next(Some(FetchFailure {
                network: true,
                stopped: false
            })),
            Some(false)
        );
        assert_eq!(
            f.next(Some(FetchFailure {
                network: true,
                stopped: false
            })),
            None
        );

        let mut server = FetchPolicy::new();
        server.next(None);
        assert_eq!(
            server.next(Some(FetchFailure {
                network: false,
                stopped: false
            })),
            None
        );

        let mut stopped = FetchPolicy::new();
        stopped.next(None);
        assert_eq!(
            stopped.next(Some(FetchFailure {
                network: true,
                stopped: true
            })),
            None
        );
    }

    #[test]
    fn status_answers() {
        assert_eq!(answer(0, 200), Answer::Continue);
        assert_eq!(answer(0, 206), Answer::Fail(NetError::Status { status: 206 }));
        assert_eq!(answer(0, 416), Answer::Fail(NetError::Status { status: 416 }));
        assert_eq!(answer(10, 206), Answer::Continue);
        assert_eq!(answer(10, 200), Answer::StartOver);
        assert_eq!(answer(10, 416), Answer::NothingLeft);
        assert_eq!(answer(10, 503), Answer::Fail(NetError::Status { status: 503 }));
        assert_eq!(answer(0, 404), Answer::Fail(NetError::Status { status: 404 }));
    }

    #[test]
    fn range_headers() {
        assert_eq!(range_header(0), "");
        assert_eq!(range_header(1234), "Range: bytes=1234-\r\n");
    }

    #[test]
    fn https_only_but_localhost() {
        assert_eq!(check_scheme(Scheme::Https, "github.com"), Ok(true));
        for host in ["localhost", "LocalHost", "127.0.0.1", "[::1]", "::1"] {
            assert_eq!(check_scheme(Scheme::Http, host), Ok(false), "{host}");
        }
        for host in ["example.com", "127.0.0.2", "localhost.example.com", "0.0.0.0"] {
            assert_eq!(check_scheme(Scheme::Http, host), Err(NetError::HttpsOnly), "{host}");
        }
        assert_eq!(check_scheme(Scheme::Other, "localhost"), Err(NetError::HttpsOnly));
    }
}
