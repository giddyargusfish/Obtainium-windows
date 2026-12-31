//! Whether a publisher asked to be left alone, read from the status and headers
//! of an HTTPS reply, never from an error message or body. Only the scheduled
//! check reads it. The note is process-wide because some publisher adapters ask
//! from helper threads.
//!
//! An unreachable host or a plain server error is not a rate limit: retrying the
//! same source first would keep every later source waiting behind a dead one.
use crate::github_metadata::{Wait, reported_wait};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use ureq::http::HeaderMap;

/// A longer wait than this is not believable from a release host.
const MAX_WAIT: u64 = 7 * 24 * 60 * 60;
/// 0 is no note, 1 a limit without a usable time, and `n + 1` is `n` seconds.
static NOTE: AtomicU64 = AtomicU64::new(0);

fn classify(status: u16, headers: &HeaderMap, now: Option<u64>) -> Option<u64> {
    let wait = match status {
        403 | 429 => reported_wait(status, headers, now)?,
        503 if headers.contains_key("retry-after") => reported_wait(429, headers, now)?,
        _ => return None,
    };
    Some(match wait {
        Wait::AtLeast(seconds) => seconds.clamp(1, MAX_WAIT) + 1,
        Wait::ManualReview => 1,
    })
}

pub(crate) fn observe(status: u16, headers: &HeaderMap) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok();
    if let Some(note) = classify(status, headers, now.map(|t| t.as_secs())) {
        NOTE.fetch_max(note, Ordering::SeqCst);
    }
}

/// Forget earlier replies before asking about one source.
pub fn clear() {
    NOTE.store(0, Ordering::SeqCst);
}

/// `Some` when a reply since `clear` was a rate limit, with the wait if stated.
pub fn take() -> Option<Option<u64>> {
    match NOTE.swap(0, Ordering::SeqCst) {
        0 => None,
        note => Some((note > 1).then(|| note - 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ureq::http::HeaderValue;

    fn note(status: u16, fields: &[(&'static str, &'static str)]) -> Option<u64> {
        let mut headers = HeaderMap::new();
        for &(name, value) in fields {
            headers.append(name, HeaderValue::from_static(value));
        }
        classify(status, &headers, Some(1_000))
    }

    #[test]
    fn only_a_stated_or_standard_limit_counts() {
        assert_eq!(note(429, &[("retry-after", "120")]), Some(121));
        assert_eq!(note(429, &[]), Some(61));
        assert_eq!(note(429, &[("retry-after", "tomorrow")]), Some(1));
        assert_eq!(note(503, &[("retry-after", "30")]), Some(31));
        assert_eq!(
            note(429, &[("retry-after", "99999999")]),
            Some(MAX_WAIT + 1)
        );
        let spent = [
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", "1900"),
        ];
        assert_eq!(note(403, &spent), Some(901));
        for status in [200, 403, 404, 500, 502, 503] {
            assert_eq!(note(status, &[]), None, "{status}");
        }
    }
}
