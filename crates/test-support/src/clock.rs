use std::sync::{Arc, RwLock};

use aw_core::Clock;
use chrono::{DateTime, Duration, Utc};

/// Deterministic injectable [`Clock`] for testing leases, budgets, timeouts,
/// and Daemon status uptime without wall-clock flakiness.
#[derive(Debug, Clone)]
pub struct FakeClock {
    now: Arc<RwLock<DateTime<Utc>>>,
}

impl FakeClock {
    pub fn new(initial: DateTime<Utc>) -> Self {
        Self {
            now: Arc::new(RwLock::new(initial)),
        }
    }

    pub fn from_rfc3339(ts: &str) -> Self {
        let parsed = DateTime::parse_from_rfc3339(ts)
            .expect("valid RFC3339 timestamp")
            .with_timezone(&Utc);
        Self::new(parsed)
    }

    pub fn set(&self, ts: DateTime<Utc>) {
        *self.now.write().expect("fake clock lock") = ts;
    }

    pub fn advance(&self, delta: Duration) {
        let mut guard = self.now.write().expect("fake clock lock");
        *guard += delta;
    }
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::from_rfc3339("2026-01-01T00:00:00Z")
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        *self.now.read().expect("fake clock lock")
    }
}
