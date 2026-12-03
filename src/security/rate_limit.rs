use std::num::NonZeroU32;
use std::time::Duration;

use governor::clock::{Clock, DefaultClock};
use governor::state::keyed::DefaultKeyedStateStore;
use governor::{Quota, RateLimiter};

pub struct UserRateLimiter {
    limiter: Option<RateLimiter<u64, DefaultKeyedStateStore<u64>, DefaultClock>>,
    clock: DefaultClock,
}

impl UserRateLimiter {
    /// Jika `per_minute == 0` atau `burst == 0`, rate limiter dinonaktifkan (unlimited).
    pub fn new(per_minute: u32, burst: u32) -> Self {
        let limiter = match (NonZeroU32::new(per_minute), NonZeroU32::new(burst)) {
            (Some(rate), Some(burst_nz)) => {
                let quota = Quota::per_minute(rate).allow_burst(burst_nz);
                Some(RateLimiter::keyed(quota))
            }
            _ => None,
        };
        Self {
            limiter,
            clock: DefaultClock::default(),
        }
    }

    /// Memeriksa kuota user. Mengembalikan `Err(wait_secs)` jika rate limit terlampaui.
    pub fn check(&self, user_id: u64) -> Result<(), u64> {
        let Some(limiter) = &self.limiter else {
            return Ok(());
        };
        match limiter.check_key(&user_id) {
            Ok(()) => Ok(()),
            Err(not_until) => {
                let wait = not_until
                    .wait_time_from(self.clock.now())
                    .as_secs()
                    .max(1);
                Err(wait)
            }
        }
    }

    pub fn retain_recent(&self) {
        if let Some(limiter) = &self.limiter {
            limiter.retain_recent();
        }
    }

    pub fn shrink_to_fit(&self) {
        if let Some(limiter) = &self.limiter {
            limiter.shrink_to_fit();
        }
    }

    pub fn cleanup_interval() -> Duration {
        Duration::from_secs(300)
    }
}
