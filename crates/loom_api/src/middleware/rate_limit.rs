//! Login throttling: after too many failed sign-ins for one account in a
//! window, further attempts are refused until the window passes.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_FAILURES: u32 = 10;
const WINDOW: Duration = Duration::from_secs(15 * 60);

static FAILURES: Mutex<Option<HashMap<String, (u32, Instant)>>> = Mutex::new(None);

fn key(account: &str) -> String {
    account.trim().to_lowercase()
}

/// Seconds to wait before `account` may try again, if it is locked.
pub fn login_blocked(account: &str) -> Option<u64> {
    let mut guard = FAILURES.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let k = key(account);
    match map.get(&k) {
        Some((count, since)) if since.elapsed() < WINDOW => {
            (*count >= MAX_FAILURES).then(|| (WINDOW - since.elapsed()).as_secs().max(1))
        }
        Some(_) => {
            map.remove(&k);
            None
        }
        None => None,
    }
}

/// Record a failed sign-in.
pub fn login_failed(account: &str) {
    let mut guard = FAILURES.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    // Keep memory bounded: drop expired entries when the map grows.
    if map.len() > 10_000 {
        map.retain(|_, (_, since)| since.elapsed() < WINDOW);
    }
    let entry = map.entry(key(account)).or_insert((0, Instant::now()));
    if entry.1.elapsed() >= WINDOW {
        *entry = (0, Instant::now());
    }
    entry.0 += 1;
}

/// Clear failures after a successful sign-in.
pub fn login_succeeded(account: &str) {
    let mut guard = FAILURES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = guard.as_mut() {
        map.remove(&key(account));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_after_repeated_failures() {
        let who = "throttle-test@example.com";
        for _ in 0..MAX_FAILURES - 1 {
            login_failed(who);
        }
        assert!(login_blocked(who).is_none());
        login_failed("THROTTLE-test@example.com");
        assert!(login_blocked(who).is_some());
        login_succeeded(who);
        assert!(login_blocked(who).is_none());
    }
}
